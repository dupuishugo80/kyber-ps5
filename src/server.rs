use crate::{CODEC_H264, CODEC_PCM, Error, PORT, Picture, Request, Sound, log};
use kymux_types::{AVPacket, CodecPacket, CodecPacketHeader, MediaPacket, MediaPacketHeader};
use kynet::Server;
use kynet::common::CommonServerOptions;
use kyproto::{AudioProtocol, VideoProtocol};
use ring::rand::SecureRandom;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::timeout;

const FIRST_CLIENT: Duration = Duration::from_secs(30);

pub struct Outputs {
    pub video: mpsc::Sender<Picture>,
    pub audio: mpsc::Sender<Sound>,
}

/// Blocks until the capture ends. Must stop when `stop` is set or the channels close,
/// and release the encoder before returning.
pub type CaptureFn = fn(u32, &AtomicBool, Outputs) -> Result<(), String>;

struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Serves one viewer, then returns.
pub async fn run(capture: CaptureFn) -> Result<(), Error> {
    kynet::init_crypto();
    let mut secret = [0; 16];
    ring::rand::SystemRandom::new().fill(&mut secret).map_err(|_| "no random source")?;
    let secret = hex(&secret);
    let cert = rcgen::generate_simple_self_signed(vec!["kyber-share".into()])?;
    let der = cert.cert.der().clone();
    let hash = hex(ring::digest::digest(&ring::digest::SHA256, &der).as_ref());
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(cert.signing_key.serialize_der().into());
    let options = CommonServerOptions {
        max_idle_timeout: Some(Duration::from_secs(4)),
        keep_alive_interval: Some(Duration::from_secs(1)),
    };
    let addr = SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), PORT);
    let server = kynet::Connection::start_server_on_addr(addr, vec![der], key, &options)?;
    log(&format!("LISTEN {hash} {secret}"));

    let result = match timeout(FIRST_CLIENT, accept(&server, &secret)).await {
        Ok(Some((conn, kbps))) => {
            log(&format!("viewer connected, {kbps} kbps"));
            serve(conn, kbps, capture).await
        }
        _ => Err("no viewer".into()),
    };
    server.close(0, "bye");
    let _ = timeout(Duration::from_secs(1), server.wait_idle()).await;
    result
}

async fn accept(server: &impl Server, secret: &str) -> Option<(kyproto::Connection, u32)> {
    loop {
        let incoming = server.accept().await?;
        let attempt = async {
            let pending = kyproto::Connection::accept_with_auth(incoming.await?).await?;
            match Request::parse(pending.get_auth().token()) {
                Some(r) if r.secret == secret => Ok((pending.accept_authentication().await?, r.kbps)),
                _ => {
                    pending.reject_authentication();
                    Err(Error::from("wrong token"))
                }
            }
        };
        match timeout(Duration::from_secs(5), attempt).await {
            Ok(Ok(viewer)) => return Some(viewer),
            Ok(Err(e)) => log(&format!("viewer refused: {e}")),
            Err(_) => log("viewer refused: timeout"),
        }
    }
}

async fn serve(conn: kyproto::Connection, kbps: u32, capture: CaptureFn) -> Result<(), Error> {
    let (_, clock) = conn.register_clock_sync_endpoint().await?;
    let (_, video) = conn.register_video_endpoint(VideoProtocol::Reliable).await?;
    let (_, audio) = conn.register_audio_endpoint(AudioProtocol::Reliable).await?;
    tokio::spawn(async move {
        if let Ok(mut clock) = clock.ready().await {
            let _ = clock.serve().await;
        }
    });
    let ready = async { tokio::try_join!(video.ready(), audio.ready()) };
    let (mut video, mut audio) = timeout(Duration::from_secs(10), ready).await??;
    video.send(codec(CODEC_H264)).await?;
    audio.send(codec(CODEC_PCM)).await?;

    let stop = StopOnDrop(Arc::new(AtomicBool::new(false)));
    let flag = stop.0.clone();
    let (video_tx, mut video_rx) = mpsc::channel::<Picture>(4);
    let (audio_tx, mut audio_rx) = mpsc::channel::<Sound>(8);
    let outputs = Outputs { video: video_tx, audio: audio_tx };
    let worker = tokio::task::spawn_blocking(move || capture(kbps, &flag, outputs));

    let send_video = async {
        while let Some(p) = video_rx.recv().await {
            video.send(media(p.data, p.read_us, p.key)).await?;
        }
        Ok::<_, Error>(())
    };
    let send_audio = async {
        while let Some(s) = audio_rx.recv().await {
            let bytes = s.samples.iter().flat_map(|v| v.to_le_bytes()).collect();
            audio.send(media(bytes, s.read_us, true)).await?;
        }
        std::future::pending::<Result<(), Error>>().await
    };
    let sent = tokio::select! {
        r = send_video => r,
        r = send_audio => r,
        _ = conn.closed() => Ok(()),
    };
    drop((video_rx, audio_rx, stop));
    worker.await??;
    sent
}

fn codec(codec: u32) -> AVPacket {
    AVPacket::Codec(CodecPacket { header: CodecPacketHeader { codec, rotation: 0, frame_size: 0 } })
}

fn media(data: Vec<u8>, read_us: i64, is_key: bool) -> AVPacket {
    AVPacket::Media(MediaPacket {
        header: MediaPacketHeader { is_config: false, is_key, pts: read_us as u64, size: data.len() as u32 },
        payload: data.into(),
    })
}
