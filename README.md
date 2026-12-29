# kyber-share-ps5

Affiche l'écran et le son de la PS5 (firmware 14.40) sur un PC Windows, avec le moins de délai possible.
Transport : [Kyber](https://gitlab.com/kyber) (QUIC, mode fiable). Vidéo H.264 1080p60, son PCM 48 kHz stéréo.

## Utilisation

Chargeur ELF actif sur la console (port 9021), puis ouvrir `kyber-share.exe`. Le payload est dans l'exe, qui l'envoie, le relance si la capture
casse (démarrage ou fermeture d'un jeu) et l'arrête à la fermeture de la fenêtre. Rien n'est installé sur la console.

Il n'y a pas de raccourci clavier. Tout est dans la barre de menu de la fenêtre et dans le menu du clic droit, aussi
disponible en plein écran (un double-clic y fait entrer et en sort).

- Paramètres : adresse IP, port du chargeur, débit, volume, réserve de son, dernières secondes gardées, dossier des vidéos, synchronisation verticale, démarrage en plein
  écran, mesures détaillées, sortie à 120 Hz. Ils s'appliquent tout de suite. Seuls l'adresse, le port, le débit et le
  120 Hz relancent la capture.
- Ils sont enregistrés dans `kyber-share.ini`, à côté de l'exe, avec la position de la fenêtre. Supprimer ce fichier
  remet les valeurs par défaut. Le 120 Hz n'est jamais enregistré.
- Réserve de son : plus basse, moins de délai ; plus haute, moins de coupures. Elle augmente seule après une coupure.
- Titre de la fenêtre : images par seconde et délais. Journal : `kyber-share.log`, à côté de l'exe.

### Console absente ou en veille

Si l'image s'arrête, la dernière reste affichée avec un bandeau : « Reprise... » après 0,4 s (jeu qui démarre, réglage changé),
« Connexion perdue » après 2 s si plus rien n'arrive de la console.

Ensuite, la fenêtre dit pourquoi il n'y a pas d'image, avec un bouton vers les paramètres :

- « La console ne répond pas » : éteinte, en veille, ou mauvaise adresse IP.
- « Le chargeur ELF ne répond pas » : la console répond, mais le chargeur est à relancer (ou le port est faux).
- « La capture ne démarre pas » : le payload est envoyé, mais rien ne vient. Après 20 essais, l'application s'arrête et propose
  « Réessayer ».

Dans les deux premiers cas rien n'est envoyé à la console : l'application essaie de la joindre toutes les 2 s environ, sans
limite, et reprend seule. Un enregistrement en cours est terminé après 30 s sans image.

### Vidéos et captures d'écran

Fichiers rangés dans `Vidéos\Kyber Share`, ou dans le dossier choisi dans les paramètres.

- Enregistrer la vidéo : MP4, image de la console telle quelle (aucune recompression) et son AAC à 192 kbit/s. Le volume réglé dans
  l'application n'y change rien. Une coupure de la capture laisse une image fixe et du silence, dans le même fichier.
- Garder les dernières secondes : écrit ce qui vient de se passer (30 s par défaut, 0 pour désactiver). Le fichier commence
  jusqu'à 5 s plus tôt. Mémoire utilisée : le débit réel multiplié par la durée, soit 440 Mo au pire à 100 Mbps.
- Capture d'écran : PNG en 1080p, quelle que soit la taille de la fenêtre.

Un fichier doit commencer par une image complète, que l'encodeur n'envoie presque jamais seul. Le PC en demande donc une au
payload au début d'un enregistrement, et toutes les 5 s tant que les dernières secondes sont gardées.

« réseau » va de la sortie de l'encodeur à la réception. « traitement PC » est le temps processeur jusqu'à l'envoi
de l'image à la carte graphique : ni l'encodeur, ni le GPU, ni l'écran n'y sont comptés.

Chaque étape de chaque image est chronométrée. Le journal en donne un résumé toutes les 10 s (lignes `profile:`) et
`kyber-share-profile.csv` le détail, en microsecondes. Il est recréé à chaque lancement et couvre environ 55 minutes.
Sur l'écran, `composed` veut dire que Windows recompose l'image (plus lent), `direct` qu'elle s'affiche sans passer par lui.
La PS5 capture l'image pendant son envoi vers l'écran : `ps5 capture and encode` dure donc environ une image de la
sortie HDMI (17 ms à 60 Hz), quel que soit le débit. L'option 120 Hz demande à la
console une sortie à 120 Hz, qui réduit ce temps de moitié, si l'écran la propose. À utiliser dans les menus : la
décocher avant de lancer un jeu, car GTA VI a planté au démarrage avec cette demande active. Après une coupure de la
capture, la demande n'est jamais refaite toute seule. La console peut refuser, par exemple si un jeu est ouvert : le titre
l'indique et l'option se décoche. Le payload rend la sortie vidéo juste après la demande : tant qu'il la garde, aucun jeu ni
aucune app ne peut l'ouvrir (écran noir). Essayé en 14.40 : la console revient
alors à 60 Hz et l'option se décoche. Le 120 Hz est donc sans effet pour l'instant. Un jeu qui gère lui-même le 120 Hz n'en a pas besoin.

Chaque session a un certificat et un secret nouveaux : un autre appareil du réseau ne peut pas s'y connecter.

## Organisation

- `src/lib.rs`, `src/jitter.rs`, `src/clip.rs`, `src/server.rs` : logique commune et serveur, testés sur PC.
- `src/bin/kyber-share/` : application Windows (Media Foundation, Direct3D 11, WASAPI).
- `ps5/` : payload. `avcap/` vient de ps5-web-stream (GPL-3.0), `ps5-std-rt/` de ps5-rust (GPL-3.0).
- `examples/stand_in.rs`, `tools/fake_loader.py`, `tools/screens.py`, `tools/settings.py`, `tools/captures.py`, `tools/sleep.py` : remplacent la console et pilotent l'exe dans les tests PC.

## Compilation

1. PS5 : `tools/build_ps5.sh`. Son en-tête indique comment installer Rust nightly. Il faut `sdk1440` et les outils LLVM
   de Visual Studio. `ps5/.cargo/config.toml` contient le chemin absolu de `sdk1440` : l'adapter à la machine.
2. PC : `cargo test --release`, puis `cargo build --release`.

## Licences

AGPL-3.0-or-later (`LICENSE`), sauf deux dossiers en GPL-3.0, avec leur propre `LICENSE`, modifiés en décembre 2026 :

- `ps5/avcap/`, de heydemoura (ps5-web-stream, version de PS5-REBORN 2.1) : encodeur AAC et demande périodique
  d'image clé retirés, journal remplacé.
- `ps5/ps5-std-rt/`, de ps5-rust : `build.rs` adapté à Windows.
