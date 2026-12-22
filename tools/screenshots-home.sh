#!/bin/bash
# Builds the made-up home folder (user "alex") the README screenshots scan: tools/screenshots-home.sh DIR
# DIR must be new or empty.
# Big files are fallocated (the app counts allocated space), each with its path written at the start so only the
# deliberate copies are byte-identical. Roughly 3 GB. Shot with the folder bind-mounted at /home/alex inside vdesk.
set -e
H=${1:?usage: tools/screenshots-home.sh DIR (a new or empty folder)}
if [ -e "$H" ] && [ -n "$(ls -A "$H")" ]; then
  echo "$H is not empty; give a new or empty folder" >&2; exit 1
fi
mkdir -p "$H"; cd "$H"
f() { # f PATH SIZE_MB AGE_DAYS
  mkdir -p "$(dirname "$1")"; fallocate -l "$((2*$2/5+1))M" "$1"; printf "%s" "$1" | dd of="$1" conv=notrunc status=none; touch -d "$3 days ago" "$1"; }
r() { # real content file so identical copies are byte-identical
  mkdir -p "$(dirname "$1")"; head -c "${2}M" /dev/urandom > "$1"; }
f Videos/Family/holiday-2022.mp4 420 900
f Videos/Family/birthday-party.mp4 260 1100
f Videos/Tutorials/rust-workshop.mkv 380 500
f Videos/Screen-recordings/demo-take1.webm 150 200
f Videos/Screen-recordings/demo-take2.webm 90 190
f Videos/trip-to-lisbon.mov 310 1500
f Pictures/Vacation/IMG_0001.jpg 12 700; f Pictures/Vacation/IMG_0002.jpg 9 700
for i in 1 2 3 4 5 6 7 8; do f Pictures/Vacation/IMG_10$i.jpg $((6+i)) $((600+i)); done
f Pictures/Wallpapers/aurora.png 28 40; f Pictures/Wallpapers/dunes.png 33 40
f Pictures/Screenshots/2023-03-02.png 4 1300; f Pictures/Screenshots/2023-07-19.png 5 1200
f Pictures/Raw/DSC_4410.nef 52 800; f Pictures/Raw/DSC_4411.nef 55 800; f Pictures/Raw/DSC_4412.nef 49 800
f Music/Albums/Northern-Lights.flac 180 1000; f Music/Albums/Slow-Tide.flac 160 1000
f Music/Albums/Paper-Boats.flac 140 1600; f Music/Podcasts/episode-221.mp3 60 90; f Music/Podcasts/episode-222.mp3 58 60
f Documents/Taxes/2021-return.pdf 8 1800; f Documents/Taxes/2022-return.pdf 9 1400
f Documents/Thesis/thesis-draft.odt 25 1700; f Documents/Thesis/figures.zip 90 1700
f Documents/Manuals/printer.pdf 30 2200; f Documents/Manuals/camera.pdf 22 2200
f Downloads/ubuntu-24.04-desktop-amd64.iso 600 1000
f Downloads/fedora-workstation.iso 480 1200
f Downloads/old-installer_1.4.2_amd64.deb 140 1600
f Downloads/zoom_amd64.deb 120 900
f Downloads/dataset-export.tar.gz 210 800
f Downloads/receipt.pdf 2 30
f Projects/webshop/node_modules/.bin/placeholder 1 100
for p in react lodash webpack typescript eslint babel; do f Projects/webshop/node_modules/$p/dist/bundle.js $((20+RANDOM%25)) 90; done
f Projects/webshop/src/app.js 1 5
for c in deps incremental build; do f Projects/orbit-sim/target/debug/$c/libs.rlib $((30+RANDOM%40)) 20; done
f Projects/orbit-sim/target/debug/orbit-sim 45 20
f Projects/orbit-sim/target/release/orbit-sim 18 20
f Projects/orbit-sim/src/main.rs 1 3
printf "{}\n" > Projects/webshop/package.json; printf "[package]\n" > Projects/orbit-sim/Cargo.toml
f .cache/mozilla/firefox/cache2/entries/a1b2 160 10
f .cache/mozilla/firefox/cache2/entries/c3d4 90 9
f .cache/pip/http/wheels/torch.whl 120 200
f .cache/pip/http/wheels/numpy.whl 40 200
f .cache/thumbnails/large/cache.png 35 15
f .cache/mesa_shader_cache/db 70 30
f .config/Code/Cache/Cache_Data/data_1 110 12
f .config/Code/CachedData/bundle.bin 60 12
f .config/Code/User/settings.json 1 12
f .var/app/org.old.Game/data/saves.dat 150 1400
f .var/app/org.old.Game/cache/shaders.bin 80 1400
f .var/app/com.example.Chat/cache/media.bin 95 600
# byte-identical duplicates with different mtimes
r Documents/Thesis/survey-data.bin 120; touch -d "1500 days ago" Documents/Thesis/survey-data.bin
cp Documents/Thesis/survey-data.bin Downloads/survey-data-copy.bin; touch -d "300 days ago" Downloads/survey-data-copy.bin
cp Documents/Thesis/survey-data.bin Projects/orbit-sim/survey-data.bin; touch -d "40 days ago" Projects/orbit-sim/survey-data.bin
r Videos/Family/clip-final.mp4 150; touch -d "800 days ago" Videos/Family/clip-final.mp4
cp Videos/Family/clip-final.mp4 "Downloads/clip-final (1).mp4"
touch -d "20 days ago" "Downloads/clip-final (1).mp4"
r Music/Albums/mixtape.wav 80; touch -d "1100 days ago" Music/Albums/mixtape.wav
cp Music/Albums/mixtape.wav Music/Podcasts/mixtape-backup.wav; touch -d "1000 days ago" Music/Podcasts/mixtape-backup.wav
du -sh --apparent-size . ; du -sh .
