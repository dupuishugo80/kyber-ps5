use crate::{Options, Shared, console};
use crate::sound::Sink;
use kyber_share::{AUDIO_ID, CLOCK_ID, Error, PORT, Request, VIDEO_ID};
use kymux_types::AVPacket;
use kynet::quinn::QuinnClientOptions;
use kyproto::{AudioProtocol, ClientAuth, ClockSyncClientProtocol, VideoProtocol};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::time::Duration;
use tokio::time::{sleep, timeout};

const MAX_FAILURES: u32 = 20;

pub enum VideoMsg {
    /// A new encoder session follows.
    Reset,
    Picture { data: Vec<u8>, read_us: i64, received_us: i64 },
}

pub fn run(options: Options, video: Sender<VideoMsg>, sound: Sink, shared: Arc<Shared>) {
    kynet::init_crypto();
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    runtime.block_on(async {
        let mut failures = 0;
        shared.status("Lancement du payload");
        while !shared.quit.load(Ordering::Relaxed) {
            let mut pictures = 0;
            let result = session(&options, &video, &sound, &shared, &mut pictures).await;
            sound.clear();
            if shared.quit.load(Ordering::Relaxed) {
                break;
            }
            failures = if pictures > 0 { 0 } else { failures + 1 };
            let reason = result.err().map_or("flux termine".to_owned(), |e| e.to_string());
            shared.log(&format!("session ended after {pictures} pictures: {reason}"));
            if failures == MAX_FAILURES {
                shared.status(&format!("Arrete apres {MAX_FAILURES} essais : {reason}"));
                break;
            }
            shared.status(&format!("Reconnexion : {reason}"));
            sleep(Duration::from_millis(if failures > 1 { 2000 } else { 200 })).await;
        }
    });
    runtime.shutdown_background();
}

async fn quit(shared: &Shared) {
    while !shared.quit.load(Ordering::Relaxed) {
        sleep(Duration::from_millis(50)).await;
    }
}

async fn session(
    options: &Options, video: &Sender<VideoMsg>, sound: &Sink, shared: &Arc<Shared>, pictures: &mut u64,
) -> Result<(), Error> {
    let (loader, elf, s) = (SocketAddr::new(options.ip, options.loader_port), options.elf.clone(), shared.clone());
    let launch = tokio::task::spawn_blocking(move || console::launch(loader, &elf, s));
    let payload = tokio::select! {
        r = launch => r??,
        _ = quit(shared) => return Ok(()),
    };
    shared.status("Connexion");
    let result = async {
        let quic = QuinnClientOptions {
            max_idle_timeout: Some(Duration::from_secs(4)),
            keep_alive_interval: Some(Duration::from_secs(1)),
            certificate_hash: Some(payload.hash),
        };
        let addr = SocketAddr::new(options.ip, PORT);
        let token = Request { secret: payload.secret, kbps: options.kbps }.to_token();
        let conn = timeout(Duration::from_secs(5), async {
            let conn = kynet::Connection::quinn_connect(addr, "kyber-share", None, &quic).await?;
            Ok::<_, Error>(kyproto::Connection::connect_with_auth(conn, &ClientAuth::new(&token)?).await?)
        })
        .await??;
        let received = tokio::select! {
            r = receive(&conn, video, sound, shared, pictures) => r,
            _ = quit(shared) => Ok(()),
        };
        conn.close();
        received
    }
    .await;
    // Relaunching before the payload has released the encoder and the port would fail.
    let _ = timeout(Duration::from_secs(4), payload.exited).await;
    result
}

// The exchange with the shortest round trip gives the least biased offset.
async fn clock_offset(clock: &mut ClockSyncClientProtocol, samples: u32) -> Result<i64, Error> {
    let mut best: Option<(i64, i64)> = None;
    for _ in 0..samples {
        if let Some(r) = clock.sync().await? {
            let sample = (r.delay_micros(), r.offset_micros());
            best = Some(best.map_or(sample, |b| b.min(sample)));
        }
    }
    best.map(|b| b.1).ok_or_else(|| "horloge non synchronisee".into())
}

async fn receive(
    conn: &kyproto::Connection, video: &Sender<VideoMsg>, sound: &Sink, shared: &Shared, pictures: &mut u64,
) -> Result<(), Error> {
    let clock = conn.connect_clock_sync_endpoint(CLOCK_ID)?;
    let pictures_in = conn.connect_video_endpoint(VIDEO_ID, VideoProtocol::Reliable)?;
    let sound_in = conn.connect_audio_endpoint(AUDIO_ID, AudioProtocol::Reliable)?;
    let ready = async { tokio::try_join!(clock.ready(), pictures_in.ready(), sound_in.ready()) };
    let (mut clock, mut pictures_in, mut sound_in) = timeout(Duration::from_secs(10), ready).await??;
    let offset = std::sync::atomic::AtomicI64::new(clock_offset(&mut clock, 20).await?);
    video.send(VideoMsg::Reset)?;
    shared.status("Ouverture de la capture");

    let receive_video = async {
        while let Some(packet) = pictures_in.recv().await? {
            let AVPacket::Media(packet) = packet else { continue };
            *pictures += 1;
            video.send(VideoMsg::Picture {
                read_us: packet.header.pts as i64 - offset.load(Ordering::Relaxed),
                received_us: kyproto::clock::now_micros()?,
                data: packet.payload.to_vec(),
            })?;
        }
        Ok::<_, Error>(())
    };
    let receive_sound = async {
        while let Some(packet) = sound_in.recv().await? {
            if let AVPacket::Media(packet) = packet {
                sound.push(&packet.payload);
            }
        }
        std::future::pending::<Result<(), Error>>().await
    };
    // The two clocks drift apart by tens of microseconds per second.
    let follow_clock = async {
        loop {
            sleep(Duration::from_secs(5)).await;
            offset.store(clock_offset(&mut clock, 5).await?, Ordering::Relaxed);
        }
        #[allow(unreachable_code)]
        Ok::<(), Error>(())
    };
    tokio::select! {
        r = receive_video => r,
        r = receive_sound => r,
        r = follow_clock => r,
    }
}
