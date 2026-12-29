use crate::recorder::Msg;
use crate::console::{self, Absent};
use crate::{LOST, Shared, Trouble, profile};
use crate::sound::Sink;
use kyber_share::clip::{Kind, Packet};
use kyber_share::{AUDIO_ID, CLOCK_ID, KEY_ID, Error, PORT, Ps5Timing, Request, VIDEO_ID};
use kymux_types::{AVPacket, DataPacket};
use kynet::quinn::QuinnClientOptions;
use kyproto::{AudioProtocol, ClientAuth, ClockSyncClientProtocol, VideoProtocol};
use std::net::SocketAddr;
use kyber_share::settings::Settings;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};
use tokio::time::{sleep, timeout};

const MAX_FAILURES: u32 = 20;
/// Failures in a row before telling the user: a game that starts causes one or two.
const SHOWN_FAILURES: u32 = 3;
/// While the last seconds are kept: they can only start on a key picture.
const KEY_INTERVAL: Duration = Duration::from_secs(5);
const SOUND_BLOCK_US: i64 = 21_333;

pub enum VideoMsg {
    /// A new encoder session follows.
    Reset,
    Picture { data: Arc<Vec<u8>>, key: bool, timing: Ps5Timing, read_us: i64, received_us: i64 },
}

pub fn run(elf: Vec<u8>, video: Sender<VideoMsg>, sound: Sink, shared: Arc<Shared>) {
    kynet::init_crypto();
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    runtime.block_on(async {
        let mut failures = 0;
        let mut absent = None;
        shared.status("Lancement du payload");
        while !shared.quit.load(Ordering::Relaxed) {
            let mut pictures = 0;
            let launch = Launch {
                elf: elf.clone(),
                epoch: shared.epoch.load(Ordering::Relaxed),
                hz120: shared.hz120.load(Ordering::Relaxed),
                settings: shared.settings(),
            };
            let epoch = launch.epoch;
            let result = session(launch, &video, &sound, &shared, &mut pictures).await;
            sound.clear();
            // A game that starts sets its own output: asking again would fight with it.
            let changed = shared.epoch.load(Ordering::Relaxed) != epoch;
            if !changed {
                shared.hz120.store(false, Ordering::Relaxed);
            }
            if shared.quit.load(Ordering::Relaxed) {
                break;
            }
            let was_absent = absent;
            absent = result.as_ref().err().and_then(|e| e.downcast_ref::<Absent>()).copied();
            failures = if pictures > 0 || changed || absent.is_some() { 0 } else { failures + 1 };
            let reason = match result {
                _ if changed => "nouveaux reglages".to_owned(),
                Err(e) => e.to_string(),
                Ok(()) => "flux termine".to_owned(),
            };
            // The console can stay off all night: only changes are worth a line.
            if absent.is_none() || absent != was_absent {
                shared.log(&format!("session ended after {pictures} pictures: {reason}"));
            }
            if changed {
                shared.set_trouble(None);
            } else if let Some(absent) = absent {
                shared.set_trouble(Some(absence(absent, &shared.settings())));
            } else if failures >= SHOWN_FAILURES {
                shared.set_trouble(Some(Trouble {
                    title: "La capture ne démarre pas",
                    text: if failures == MAX_FAILURES {
                        format!("{MAX_FAILURES} essais sans succès.\nDétail : {reason}")
                    } else {
                        format!("Nouvel essai automatique.\nDétail : {reason}")
                    },
                    stopped: failures == MAX_FAILURES,
                }));
            }
            if failures == MAX_FAILURES {
                shared.status("Arrete");
                changed_or_quit(&shared, epoch).await;
                failures = 0;
                continue;
            }
            shared.status(&format!("Reconnexion : {reason}"));
            let pause = Duration::from_millis(match failures {
                0 | 1 if absent.is_none() => 200,
                0..=5 => 2_000,
                _ => 10_000,
            });
            let _ = timeout(pause, changed_or_quit(&shared, epoch)).await;
        }
    });
    runtime.shutdown_background();
}

fn absence(absent: Absent, settings: &Settings) -> Trouble {
    let (ip, port) = (settings.ip, settings.loader_port);
    let (title, text) = match absent {
        Absent::Console => (
            "La console ne répond pas",
            format!("Elle est éteinte, en veille, ou son adresse n'est pas {ip}.\nL'image reviendra toute seule dès qu'elle répondra."),
        ),
        Absent::Loader => (
            "Le chargeur ELF ne répond pas",
            format!(
                "{ip} répond, mais rien n'écoute sur le port {port}.\n\
                 Relance le chargeur ELF sur la console, ou vérifie l'adresse et le port.\nL'image reviendra ensuite toute seule."
            ),
        ),
    };
    Trouble { title, text, stopped: false }
}

struct Launch {
    elf: Vec<u8>,
    epoch: u64,
    hz120: bool,
    settings: Settings,
}

async fn quit(shared: &Shared) {
    while !shared.quit.load(Ordering::Relaxed) {
        sleep(Duration::from_millis(50)).await;
    }
}

async fn changed_or_quit(shared: &Shared, epoch: u64) {
    while shared.epoch.load(Ordering::Relaxed) == epoch && !shared.quit.load(Ordering::Relaxed) {
        sleep(Duration::from_millis(50)).await;
    }
}

async fn session(
    Launch { elf, epoch, hz120, settings }: Launch, video: &Sender<VideoMsg>, sound: &Sink, shared: &Arc<Shared>, pictures: &mut u64,
) -> Result<(), Error> {
    let (loader, s) = (SocketAddr::new(settings.ip, settings.loader_port), shared.clone());
    let launch = tokio::task::spawn_blocking(move || console::launch(loader, &elf, s));
    let payload = tokio::select! {
        r = launch => r??,
        _ = quit(shared) => return Ok(()),
    };
    shared.log("start: payload running");
    shared.resuming.store(true, Ordering::Relaxed);
    shared.status("Connexion");
    let result = async {
        let quic = QuinnClientOptions {
            max_idle_timeout: Some(Duration::from_secs(4)),
            keep_alive_interval: Some(Duration::from_secs(1)),
            certificate_hash: Some(payload.hash),
        };
        let addr = SocketAddr::new(settings.ip, PORT);
        let token = Request { secret: payload.secret, kbps: settings.kbps, hz120 }.to_token();
        let conn = timeout(Duration::from_secs(5), async {
            let conn = kynet::Connection::quinn_connect(addr, "kyber-share", None, &quic).await?;
            Ok::<_, Error>(kyproto::Connection::connect_with_auth(conn, &ClientAuth::new(&token)?).await?)
        })
        .await??;
        shared.log("start: connected");
        let received = tokio::select! {
            r = receive(&conn, video, sound, shared, pictures) => r,
            _ = changed_or_quit(shared, epoch) => Ok(()),
        };
        conn.close();
        received
    }
    .await;
    if shared.silence() < LOST {
        shared.resuming.store(true, Ordering::Relaxed);
    }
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
    let keys = conn.connect_data_endpoint(KEY_ID)?;
    let ready = async { tokio::try_join!(clock.ready(), pictures_in.ready(), sound_in.ready(), keys.ready()) };
    let (mut clock, mut pictures_in, mut sound_in, (mut keys, _keys_in)) = timeout(Duration::from_secs(10), ready).await??;
    shared.log("start: streams ready");
    let offset = std::sync::atomic::AtomicI64::new(clock_offset(&mut clock, 20).await?);
    shared.log("start: clocks synchronised");
    video.send(VideoMsg::Reset)?;
    shared.status("Ouverture de la capture");

    let recorder = shared.recorder.get().ok_or("enregistreur absent")?;
    let last_key = std::sync::Mutex::new(Instant::now());
    let receive_video = async {
        while let Some(packet) = pictures_in.recv().await? {
            let AVPacket::Media(packet) = packet else { continue };
            let received_us = kyproto::clock::now_micros()?;
            let (timing, data) = Ps5Timing::split(&packet.payload).ok_or("image illisible")?;
            *pictures += 1;
            shared.last_data.store(profile::now(), Ordering::Relaxed);
            shared.resuming.store(false, Ordering::Relaxed);
            if *pictures == 1 {
                shared.log("start: first picture received");
                shared.set_trouble(None);
            }
            let read_us = packet.header.pts as i64 - offset.load(Ordering::Relaxed);
            let data = Arc::new(data.to_vec());
            let key = packet.header.is_key;
            if key {
                *last_key.lock().unwrap() = Instant::now();
            }
            let kind = if key { Kind::Key } else { Kind::Delta };
            recorder.send(Msg::Packet(Packet { kind, at_us: read_us - timing.capture as i64, data: data.clone() }))?;
            video.send(VideoMsg::Picture {
                read_us,
                received_us,
                key,
                timing,
                data,
            })?;
        }
        Ok::<_, Error>(())
    };
    let receive_sound = async {
        while let Some(packet) = sound_in.recv().await? {
            if let AVPacket::Media(packet) = packet {
                let read_us = packet.header.pts as i64 - offset.load(Ordering::Relaxed);
                sound.push(&packet.payload, read_us);
                let data = Arc::new(packet.payload.to_vec());
                recorder.send(Msg::Packet(Packet { kind: Kind::Sound, at_us: read_us - SOUND_BLOCK_US, data }))?;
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
    let ask_keys = async {
        let mut asked = Instant::now();
        loop {
            sleep(Duration::from_millis(50)).await;
            let late = last_key.lock().unwrap().elapsed().min(asked.elapsed()) > KEY_INTERVAL;
            if shared.key_wanted.swap(false, Ordering::Relaxed) || (late && shared.settings().replay_s > 0) {
                asked = Instant::now();
                keys.send(DataPacket { payload: vec![1].into() }).await?;
            }
        }
        #[allow(unreachable_code)]
        Ok::<(), Error>(())
    };
    tokio::select! {
        r = ask_keys => r,
        r = receive_video => r,
        r = receive_sound => r,
        r = follow_clock => r,
    }
}
