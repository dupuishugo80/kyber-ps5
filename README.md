# kyber-share-ps5

Affiche l'écran et le son de la PS5 (firmware 14.40) sur un PC Windows, avec le moins de délai possible.
Transport : [Kyber](https://gitlab.com/kyber) (QUIC, mode fiable). Vidéo H.264 1080p60, son PCM 48 kHz stéréo.

## Utilisation

Chargeur ELF actif sur la console (port 9021), puis :

    kyber-share.exe [adresse IP] [--kbps 1000-50000]

Par défaut : `192.168.137.10` et 20000 kbit/s. Le payload est dans l'exe, qui l'envoie, le relance si la capture
casse (démarrage ou fermeture d'un jeu) et l'arrête à la fermeture de la fenêtre. Rien n'est installé sur la console.

- F11 ou double-clic : plein écran. Échap : quitter le plein écran.
- V : synchronisation verticale. Coupée par défaut : moins de délai, mais déchirures possibles.
- Titre de la fenêtre : images par seconde et délais. Journal : `kyber-share.log`, à côté de l'exe.

« réseau » va de la sortie de l'encodeur à la réception. « traitement PC » est le temps processeur jusqu'à l'envoi
de l'image à la carte graphique : ni l'encodeur, ni le GPU, ni l'écran n'y sont comptés.

Chaque session a un certificat et un secret nouveaux : un autre appareil du réseau ne peut pas s'y connecter.

## Organisation

- `src/lib.rs`, `src/jitter.rs`, `src/server.rs` : logique commune et serveur, testés sur PC.
- `src/bin/kyber-share/` : application Windows (Media Foundation, Direct3D 11, WASAPI).
- `ps5/` : payload. `avcap/` vient de ps5-web-stream (GPL-3.0), `ps5-std-rt/` de ps5-rust (GPL-3.0).
- `examples/stand_in.rs` : remplace la console dans les tests PC.

## Compilation

1. PS5, depuis `ps5/` : Rust nightly avec `rust-src`, `PS5_PAYLOAD_SDK` vers `sdk1440`, `LLVM_BIN` vers les outils LLVM
   de Visual Studio, ces outils et `sdk1440/win` dans le `PATH`, puis `cargo build --release`.
   Copier `kyber-share-ps5` dans `dist/kyber-share-ps5.elf`.
   `ps5/.cargo/config.toml` contient le chemin absolu de `sdk1440` : l'adapter à la machine.
2. PC : `cargo test --release`, puis `cargo build --release`.

## Licences

AGPL-3.0-or-later (`LICENSE`), sauf deux dossiers en GPL-3.0, avec leur propre `LICENSE`, modifiés en décembre 2026 :

- `ps5/avcap/`, de heydemoura (ps5-web-stream, version de PS5-REBORN 2.1) : encodeur AAC et demande périodique
  d'image clé retirés, journal remplacé.
- `ps5/ps5-std-rt/`, de ps5-rust : `build.rs` adapté à Windows.
