"""Print the H.264 SPS colour info (VUI) of an MP4 - checks that players will pick the right colour matrix."""
import sys

def boxes(b, off, end):
    while off + 8 <= end:
        size = int.from_bytes(b[off:off+4], 'big'); typ = b[off+4:off+8].decode('latin1')
        if size == 1: size = int.from_bytes(b[off+8:off+16], 'big')
        if size == 0: size = end - off
        yield typ, off, size
        off += size

def find(b, path, off=0, end=None):
    end = len(b) if end is None else end
    for typ, o, s in boxes(b, off, end):
        if typ == path[0]:
            if len(path) == 1: return o, s
            hdr = 8
            if typ == 'stsd': hdr = 16
            elif typ == 'avc1': hdr = 8 + 78
            r = find(b, path[1:], o + hdr, o + s)
            if r: return r
    return None

class Bits:
    def __init__(s, d): s.d, s.p = d, 0
    def u(s, n):
        v = 0
        for _ in range(n):
            v = (v << 1) | ((s.d[s.p >> 3] >> (7 - (s.p & 7))) & 1); s.p += 1
        return v
    def ue(s):
        z = 0
        while s.u(1) == 0: z += 1
        return (1 << z) - 1 + s.u(z)
    def se(s):
        v = s.ue(); return (v + 1) // 2 if v & 1 else -(v // 2)

b = open(sys.argv[1], 'rb').read()
trak_start = 0
for typ, o, s in boxes(b, 0, len(b)):
    if typ == 'moov': moov = (o, s)
for typ, o, s in boxes(b, moov[0] + 8, moov[0] + moov[1]):
    if typ != 'trak': continue
    r = find(b, ['mdia', 'minf', 'stbl', 'stsd', 'avc1', 'avcC'], o + 8, o + s)
    if not r: continue
    ao, asz = r; c = b[ao+8:ao+asz]
    spslen = int.from_bytes(c[6:8], 'big'); raw = c[8:8+spslen]
    rbsp = bytearray(); z = 0
    for x in raw:
        if z >= 2 and x == 3: z = 0; continue
        rbsp.append(x); z = z + 1 if x == 0 else 0
    bs = Bits(bytes(rbsp[1:]))
    prof = bs.u(8); bs.u(8); lvl = bs.u(8); bs.ue()
    if prof in (100,110,122,244,44,83,86,118,128,138,139,134,135):
        cf = bs.ue()
        if cf == 3: bs.u(1)
        bs.ue(); bs.ue(); bs.u(1)
        if bs.u(1): print('scaling matrix present - stop'); sys.exit()
    bs.ue(); pt = bs.ue()
    if pt == 0: bs.ue()
    elif pt == 1:
        bs.u(1); bs.se(); bs.se(); [bs.se() for _ in range(bs.ue())]
    bs.ue(); bs.u(1); wm = bs.ue() + 1; hm = bs.ue() + 1; fmo = bs.u(1)
    if not fmo: bs.u(1)
    bs.u(1)
    if bs.u(1): [bs.ue() for _ in range(4)]
    vui = bs.u(1)
    print(f'profile={prof} level={lvl} mbs={wm}x{hm} vui={vui}')
    if vui:
        if bs.u(1):
            if bs.u(8) == 255: bs.u(16); bs.u(16)
        if bs.u(1): bs.u(1)
        if bs.u(1):
            vf = bs.u(3); full = bs.u(1); cd = bs.u(1)
            print(f'video_signal_type: format={vf} full_range={full} colour_desc={cd}', end=' ')
            if cd: print(f'primaries={bs.u(8)} transfer={bs.u(8)} matrix={bs.u(8)}')
            else: print()
        else:
            print('no video_signal_type -> players guess the matrix')
