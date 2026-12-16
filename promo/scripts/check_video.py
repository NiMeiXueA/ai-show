"""Sanity-check the rendered MP4: tracks, durations, frame count, then grab frames for contact sheets.

python scripts/check_video.py out/cc-pet-promo.mp4 12.2 22.3 ...   (times in seconds)
"""
import struct
import sys
from pathlib import Path

import cv2

path = sys.argv[1]
b = open(path, 'rb').read()


def boxes(off, end):
    while off + 8 <= end:
        size, typ = struct.unpack('>I4s', b[off:off + 8])
        if size == 1:
            size = struct.unpack('>Q', b[off + 8:off + 16])[0]
        yield typ.decode('latin1'), off, size
        off += size


def child(off, size, name, hdr=8):
    for t, o, s in boxes(off + hdr, off + size):
        if t == name:
            return o, s
    return None


moov = next((o, s) for t, o, s in boxes(0, len(b)) if t == 'moov')
mvhd = child(*moov, 'mvhd')
v = b[mvhd[0] + 8]
ts, dur = (struct.unpack('>II', b[mvhd[0] + 20:mvhd[0] + 28]) if v == 0 else struct.unpack('>IQ', b[mvhd[0] + 28:mvhd[0] + 40]))
print(f'file {Path(path).stat().st_size / 1e6:.1f} MB, movie {dur / ts:.3f}s')
for t, o, s in boxes(moov[0] + 8, moov[0] + moov[1]):
    if t != 'trak':
        continue
    mdia = child(o, s, 'mdia')
    mdhd = child(*mdia, 'mdhd')
    mv = b[mdhd[0] + 8]
    mts, mdur = (struct.unpack('>II', b[mdhd[0] + 20:mdhd[0] + 28]) if mv == 0 else struct.unpack('>IQ', b[mdhd[0] + 28:mdhd[0] + 40]))
    hdlr = child(*mdia, 'hdlr')
    kind = b[hdlr[0] + 16:hdlr[0] + 20].decode()
    stbl = child(*child(*mdia, 'minf'), 'stbl')
    stsd = child(*stbl, 'stsd')
    codec = b[stsd[0] + 20:stsd[0] + 24].decode('latin1')
    stsz = child(*stbl, 'stsz')
    count = struct.unpack('>I', b[stsz[0] + 16:stsz[0] + 20])[0]
    print(f'  track {kind} {codec}: {mdur / mts:.3f}s, {count} samples, {mts} Hz timescale')

cap = cv2.VideoCapture(path)
print(f'cv2: {int(cap.get(cv2.CAP_PROP_FRAME_COUNT))} frames @ {cap.get(cv2.CAP_PROP_FPS):.2f} fps')
out = Path('out/stills')
out.mkdir(parents=True, exist_ok=True)
for old in out.glob('*.png'):
    old.unlink()
for t in map(float, sys.argv[2:]):
    cap.set(cv2.CAP_PROP_POS_FRAMES, round(t * 60))
    ok, fr = cap.read()
    if ok:
        cv2.imwrite(str(out / f'v{t:06.2f}.png'), fr)
print('frames ->', out)
