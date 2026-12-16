"""Original soundtrack + sound design for the CC Pet promo, synthesised from scratch with numpy.

96 BPM (beat 0.625 s, bar 2.5 s) so every scene cut in app.js lands on a bar line. Writes assets/music.wav
(48 kHz, 16-bit stereo). Every event time below mirrors a moment in app.js.
"""
import wave
from pathlib import Path

import numpy as np
from scipy import signal

SR = 48000
DUR = 65.0
N = int(SR * DUR)
BEAT, BAR = 0.625, 2.5
OUT = Path(__file__).resolve().parents[1] / "assets" / "music.wav"
rs = np.random.default_rng(7)

dry = np.zeros((2, N), np.float32)       # music bed, dry
verb = np.zeros((2, N), np.float32)      # music bed, reverb send
delay = np.zeros((2, N), np.float32)     # ping-pong delay send
duckbus = np.zeros((2, N), np.float32)   # pads/bass/arp: sidechained to the kick
sdry = np.zeros((2, N), np.float32)      # sound effects, dry
sverb = np.zeros((2, N), np.float32)     # sound effects, reverb send
kicks = []
SFX = False  # when True, dry/verb sends go to the sound-effects buses


def D():
    return sdry if SFX else dry


def V():
    return sverb if SFX else verb


def mtof(m):
    return 440.0 * 2 ** ((m - 69) / 12)


def tt(n):
    return np.arange(n) / SR


def put(bus, sig, t0, gain=1.0, pan=0.0):
    """Mix a mono or stereo signal into a bus at time t0 with constant-power pan."""
    i0 = int(round(t0 * SR))
    if i0 >= N:
        return
    if sig.ndim == 1:
        a = (pan + 1) * np.pi / 4
        sig = np.vstack([sig * np.cos(a), sig * np.sin(a)]) * np.sqrt(2)
    n = min(sig.shape[1], N - i0)
    if i0 < 0:
        sig, n, i0 = sig[:, -i0:], min(sig.shape[1] + i0, N), 0
    bus[:, i0:i0 + n] += sig[:, :n] * gain


def env_adsr(n, a=0.01, d=0.1, s=0.7, r=0.3, hold=None):
    t = tt(n)
    hold = (n / SR - r) if hold is None else hold
    e = np.where(t < a, t / max(a, 1e-6), np.where(t < a + d, 1 - (1 - s) * (t - a) / max(d, 1e-6), s))
    rel = np.clip((t - hold) / max(r, 1e-6), 0, 1)
    return e * (1 - rel) ** 2


def polysaw(f, n, phase=0.0):
    dt = f / SR
    ph = (phase + dt * np.arange(n)) % 1.0
    blep = np.where(ph < dt, (ph / dt) * 2 - (ph / dt) ** 2 - 1,
                    np.where(ph > 1 - dt, ((ph - 1) / dt) ** 2 + 2 * (ph - 1) / dt + 1, 0))
    return 2 * ph - 1 - blep


def lp(x, fc, order=2):
    b, a = signal.butter(order, min(fc, SR * 0.45) / (SR / 2), "low")
    return signal.lfilter(b, a, x, axis=-1)


def hp(x, fc, order=2):
    b, a = signal.butter(order, fc / (SR / 2), "high")
    return signal.lfilter(b, a, x, axis=-1)


def bp(x, lo, hi, order=2):
    b, a = signal.butter(order, [lo / (SR / 2), min(hi, SR * 0.45) / (SR / 2)], "band")
    return signal.lfilter(b, a, x, axis=-1)


def sweep_filter(x, f0, f1, kind="low", q_bw=1.0, block=256):
    """Time-varying filter (exponential cutoff sweep), processed in blocks."""
    y = np.zeros_like(x)
    nb = int(np.ceil(len(x) / block))
    zi = None
    for k in range(nb):
        fc = f0 * (f1 / f0) ** (k / max(1, nb - 1))
        if kind == "band":
            lo, hi = fc / (1 + q_bw), fc * (1 + q_bw)
            b, a = signal.butter(2, [lo / (SR / 2), min(hi, SR * 0.45) / (SR / 2)], "band")
        else:
            b, a = signal.butter(2, min(fc, SR * 0.45) / (SR / 2), kind)
        if zi is None or len(zi) != max(len(a), len(b)) - 1:
            zi = signal.lfilter_zi(b, a) * 0
        seg = x[k * block:(k + 1) * block]
        y[k * block:k * block + len(seg)], zi = signal.lfilter(b, a, seg, zi=zi)
    return y


# ------------------------------------------------------------------ instruments
def pad(notes, t0, dur, gain, cutoff, attack=0.7, release=1.6):
    n = int((dur + release) * SR)
    out = np.zeros((2, n))
    for m in notes:
        f = mtof(m)
        for j, det in enumerate((-0.16, -0.07, 0.0, 0.07, 0.16)):
            v = polysaw(f * 2 ** (det / 12), n, rs.random())
            pan = (-0.7, 0.5, 0.0, -0.5, 0.7)[j]
            a = (pan + 1) * np.pi / 4
            out[0] += v * np.cos(a)
            out[1] += v * np.sin(a)
    out = hp(lp(out, cutoff, 2), 140)
    e = env_adsr(n, attack, 0.5, 0.85, release, hold=dur)
    put(duckbus, out * e / (len(notes) * 3.2), t0, gain)
    put(V(), out * e / (len(notes) * 3.2), t0, gain * 0.35)


def bass(m, t0, dur, gain, kind="sub"):
    n = int((dur + 0.15) * SR)
    t = tt(n)
    f = mtof(m)
    if kind == "sub":
        x = np.sin(2 * np.pi * f * t) + 0.25 * np.sin(4 * np.pi * f * t)
        e = env_adsr(n, 0.04, 0.2, 0.9, 0.15, hold=dur)
    else:  # pulse
        x = lp(polysaw(f, n), 380) * 1.6 + 0.8 * np.sin(2 * np.pi * f * t)
        e = env_adsr(n, 0.005, 0.18, 0.35, 0.08, hold=dur)
    put(duckbus, np.tanh(x * e * 1.4), t0, gain)


def pluck(m, t0, gain, pan=0.0, decay=0.22, send=0.35):
    n = int(SR * 0.9)
    t = tt(n)
    f = mtof(m)
    x = np.sin(2 * np.pi * f * t) + 0.35 * np.sin(4 * np.pi * f * t) * np.exp(-t / 0.05) + 0.15 * np.sin(6 * np.pi * f * t) * np.exp(-t / 0.03)
    e = np.minimum(t / 0.003, 1) * np.exp(-t / decay)
    put(duckbus, x * e, t0, gain, pan)
    put(delay, x * e, t0, gain * send, pan)


def bell(m, t0, gain, dur=2.6, pan=0.0, send=0.6):
    n = int(SR * dur)
    t = tt(n)
    f = mtof(m)
    idx = 3.2 * np.exp(-t / 0.35) + 0.4
    x = np.sin(2 * np.pi * f * t + idx * np.sin(2 * np.pi * f * 1.4 * t))
    x += 0.35 * np.sin(2 * np.pi * f * 2.0 * t) * np.exp(-t / 0.25)
    e = np.minimum(t / 0.002, 1) * np.exp(-t / (dur * 0.32))
    put(D(), x * e, t0, gain, pan)
    put(V(), x * e, t0, gain * send, pan)


def kick(t0, gain=1.0):
    n = int(SR * 0.5)
    t = tt(n)
    f = 46 + 110 * np.exp(-t / 0.03)
    ph = 2 * np.pi * np.cumsum(f) / SR
    x = np.sin(ph) * np.exp(-t / 0.22)
    click = hp(rs.standard_normal(n), 3000) * np.exp(-t / 0.004) * 0.25
    put(D(), np.tanh((x + click) * 1.6), t0, gain)
    kicks.append((t0, gain))


def clap(t0, gain=1.0):
    n = int(SR * 0.4)
    t = tt(n)
    nz = bp(rs.standard_normal(n), 900, 4200)
    e = np.zeros(n)
    for k, off in enumerate((0, 0.009, 0.018, 0.027)):
        e += np.where(t >= off, np.exp(-(t - off) / (0.012 if k < 3 else 0.12)), 0)
    put(D(), nz * e * 0.55, t0, gain, 0.05)
    put(V(), nz * e * 0.55, t0, gain * 0.5)


def snare(t0, gain=1.0):
    n = int(SR * 0.25)
    t = tt(n)
    x = bp(rs.standard_normal(n), 1200, 7000) * np.exp(-t / 0.07) + 0.5 * np.sin(2 * np.pi * 190 * t) * np.exp(-t / 0.05)
    put(D(), x * 0.6, t0, gain)
    put(V(), x * 0.6, t0, gain * 0.3)


def hat(t0, gain=1.0, open_=False, pan=0.25):
    n = int(SR * (0.35 if open_ else 0.06))
    t = tt(n)
    x = hp(rs.standard_normal(n), 7500) * np.exp(-t / (0.11 if open_ else 0.018))
    put(D(), x * 0.35, t0, gain, pan)


def tick(t0, f=2400, gain=0.12, dur=0.035, pan=0.0):
    n = int(SR * dur * 3)
    t = tt(n)
    x = np.sin(2 * np.pi * f * t) * np.exp(-t / dur)
    put(D(), x, t0, gain, pan)
    put(V(), x, t0, gain * 0.3, pan)


def keyclick(t0, gain=0.09):
    n = int(SR * 0.03)
    t = tt(n)
    x = bp(rs.standard_normal(n), 1800, 6000) * np.exp(-t / 0.004) + 0.3 * np.sin(2 * np.pi * 3100 * t) * np.exp(-t / 0.006)
    put(D(), x, t0, gain, rs.uniform(-0.3, 0.3))


def pop(t0, f0=500, f1=1100, gain=0.18, pan=0.0):
    n = int(SR * 0.16)
    t = tt(n)
    f = f0 + (f1 - f0) * (1 - np.exp(-t / 0.03))
    x = np.sin(2 * np.pi * np.cumsum(f) / SR) * np.exp(-t / 0.045)
    put(D(), x, t0, gain, pan)
    put(V(), x, t0, gain * 0.4, pan)


def impact(t0, gain=1.0, size=1.0):
    n = int(SR * 3.5)
    t = tt(n)
    f = 28 + 34 * np.exp(-t / 0.35)
    boom = np.sin(2 * np.pi * np.cumsum(f) / SR) * np.exp(-t / (1.1 * size))
    nz = lp(rs.standard_normal(n), 1400) * np.exp(-t / 0.3) * 0.5
    crack = hp(rs.standard_normal(n), 2500) * np.exp(-t / 0.05) * 0.25
    x = np.tanh((boom * 1.3 + nz + crack) * 1.2)
    put(D(), x, t0, gain)
    put(V(), nz + crack, t0, gain * 0.9)
    kicks.append((t0, gain * 1.6))


def riser(t0, t1, gain=0.5, f0=250, f1=9000):
    n = int((t1 - t0) * SR)
    t = tt(n)
    nz = sweep_filter(rs.standard_normal(n), f0, f1, "band", 0.5)
    tone = np.sin(2 * np.pi * np.cumsum(180 * (12 ** (t / t[-1]))) / SR) * 0.15
    e = (t / t[-1]) ** 2.2
    x = (nz + tone) * e
    put(D(), np.vstack([x, np.roll(x, 400)]), t0, gain)
    put(V(), x, t0, gain * 0.4)


def whoosh(t0, dur=0.7, gain=0.4, up=True):
    n = int(dur * SR)
    t = tt(n)
    f0, f1 = (500, 4500) if up else (4500, 500)
    x = sweep_filter(rs.standard_normal(n), f0, f1, "band", 0.6)
    e = np.sin(np.pi * np.clip(t / dur, 0, 1)) ** 2
    pan = np.linspace(-0.8, 0.8, n)
    a = (pan + 1) * np.pi / 4
    st = np.vstack([x * e * np.cos(a), x * e * np.sin(a)]) * np.sqrt(2)
    put(D(), st, t0, gain)
    put(V(), st, t0, gain * 0.4)


def shimmer(t0, gain=0.25, notes=(78, 81, 83, 86, 88, 90, 93), step=0.045):
    for i, m in enumerate(notes):
        bell(m, t0 + i * step, gain * (0.8 + 0.2 * (i % 2)), dur=1.6, pan=-0.6 + 1.2 * i / max(1, len(notes) - 1), send=0.8)


def shing(t0, gain=0.2, dur=0.9):
    n = int(dur * SR)
    t = tt(n)
    x = sweep_filter(rs.standard_normal(n), 3000, 12000, "band", 0.25)
    e = np.minimum(t / 0.25, 1) * np.exp(-np.maximum(t - 0.25, 0) / 0.2)
    put(D(), x * e, t0, gain, 0.3)
    put(V(), x * e, t0, gain * 0.6)


# ------------------------------------------------------------------ harmony
CH = {
    "Bm": ([59, 62, 66, 69], 35),
    "G": ([55, 59, 62, 66], 31),
    "D": ([54, 57, 62, 64], 38),
    "A": ([57, 61, 64, 71], 33),
}
PROG = ["Bm", "G", "D", "A"]
NBARS = 26
chords = [PROG[b % 4] for b in range(NBARS)]
chords[0] = chords[1] = "Bm"
chords[22], chords[23], chords[24], chords[25] = "A", "D", "G", "D"

for b in range(NBARS):
    t0 = b * BAR
    notes, root = CH[chords[b]]
    if b < 2:
        pad([n - 12 for n in notes[:2]] + notes[:2], t0, BAR, 0.5 + 0.25 * b, 520 + 300 * b, attack=1.2)
    elif b < 5:
        pad(notes + [notes[0] + 12], t0, BAR, 0.62, 2300)
    elif b < 21:
        pad(notes, t0, BAR, 0.46, 3000 if b not in (9,) else 1800)
    elif b < 23:
        pad(notes + [notes[1] + 12], t0, BAR, 0.5, 3000 + (b - 21) * 2500)
    else:
        last = b == NBARS - 1
        pad(notes + [notes[0] + 12, notes[2] + 12], t0, BAR + (1.5 if last else 0), 0.7, 3400, attack=0.4, release=2.5)

    # bass
    if 2 <= b < 5:
        bass(root + 12, t0, BAR - 0.05, 0.5)
    elif 5 <= b < 21:
        if b == 9:  # breakdown bar (reference card)
            bass(root + 12, t0, BAR - 0.05, 0.35)
        else:
            for k in range(8):
                bass(root + 12, t0 + k * BEAT / 2, BEAT / 2 - 0.04, 0.42 if k % 2 else 0.3, "pulse")
    elif 21 <= b < 23:
        for k in range(4):
            bass(root + 12, t0 + k * BEAT, BEAT - 0.06, 0.5, "pulse")
    else:
        bass(root + 12, t0, BAR - 0.05 + (1.5 if b == NBARS - 1 else 0), 0.55)

    # arpeggio (16ths) during the groove, slower in the finale
    if 5 <= b < 21 and b != 9:
        seq = [0, 1, 2, 3, 4, 3, 2, 1]
        tones = notes + [notes[0] + 12, notes[1] + 12]
        for k in range(16):
            m = tones[seq[k % 8] % len(tones)] + 12
            pluck(m, t0 + k * BEAT / 4, 0.085 if k % 4 else 0.12, pan=(-0.35 if k % 2 else 0.35))
    if b >= 23:
        tones = notes + [notes[0] + 12]
        for k in range(8):
            if b == NBARS - 1 and k > 3:
                break
            pluck(tones[(k * 2) % len(tones)] + 12, t0 + k * BEAT / 2, 0.06, pan=(-0.4 if k % 2 else 0.4), decay=0.4, send=0.5)

# ------------------------------------------------------------------ drums
for i in range(int(DUR / BEAT)):
    t = i * BEAT
    beat = i % 4
    if 5.0 <= t < 12.5:
        if beat == 0 and t > 5.1:
            kick(t, 0.7)
        if abs(t - 11.875) < 1e-6:
            kick(t, 0.5)
    elif (12.5 <= t < 22.5) or (24.375 <= t < 52.5):
        kick(t, 0.9)
        hat(t + BEAT / 2, 0.8 if beat != 3 else 0.6, open_=(beat == 3))
        if beat in (1, 3):
            clap(t, 0.55)
        if t >= 30:
            hat(t + BEAT / 4, 0.3, pan=-0.3)
            hat(t + 3 * BEAT / 4, 0.3, pan=-0.3)
    elif 52.5 <= t < 57.5:  # montage: a hit on every beat
        kick(t, 1.0)
        clap(t, 0.45)
        notes, _ = CH[chords[int(t // BAR)]]
        for m in notes:
            pluck(m + 12, t, 0.07, decay=0.18)
        hat(t + BEAT / 2, 0.7)
# fills before the big cuts
for t1 in (30.0, 40.0, 47.5):
    for k in range(4):
        snare(t1 - BEAT + k * BEAT / 4, 0.25 + 0.12 * k)
for k in range(16):  # snare roll into the finale
    tt0 = 56.25 + 1.25 * (1 - (1 - k / 16) ** 1.6)
    snare(tt0, 0.15 + 0.35 * k / 16)

# ------------------------------------------------------------------ sound design (mirrors app.js)
SFX = True
# cold open: typing + tool lines
for i in range(1, 17):
    keyclick(0.35 + i * 1.2 / 16)
for i, t0 in enumerate((1.85, 1.97, 2.09, 2.21)):
    tick(t0, 1800 + i * 300, 0.05)
whoosh(2.45, 0.9, 0.12, up=True)
whoosh(3.25, 0.9, 0.1, up=True)
riser(2.6, 5.0, 0.55)
# hero
impact(5.0, 1.0, 1.4)
SFX = False
for m, tb in ((86, 5.0), (81, 6.25), (78, 6.875), (88, 7.5), (85, 8.75), (81, 9.375), (86, 10.0), (83, 10.625), (78, 11.25), (81, 11.875)):
    bell(m, tb, 0.2, dur=2.4, pan=0.2 * np.sin(tb))
SFX = True
shimmer(6.2, 0.06)
shing(7.3, 0.12)
pop(9.4, 520, 1250, 0.16)
shimmer(9.45, 0.04, notes=(90, 93, 95))
whoosh(11.4, 0.9, 0.3, up=True)
whoosh(12.3, 0.7, 0.18, up=False)
# live status
for k, t0 in enumerate((13.0, 14.25, 15.5, 16.75, 18.0)):
    pop(t0, 700 + k * 90, 1500 + k * 140, 0.11, pan=0.4)
for t0 in (13.3, 14.45, 14.6, 14.75, 15.85, 18.3):
    tick(t0, 2600, 0.045, pan=-0.3)
bell(88, 19.3, 0.2, dur=2.0)   # ding
bell(85, 19.62, 0.2, dur=2.4)  # dong
shimmer(20.75, 0.09, notes=(78, 81, 85, 88, 90, 93, 97))
impact(20.75, 0.35, 0.6)
whoosh(21.85, 0.9, 0.3, up=True)
# 35 actions
shimmer(22.45, 0.06, notes=(81, 86, 90))
for k in range(10):
    tick(23.05 + k * 0.09, 1200 + 180 * k, 0.03)
riser(23.0, 24.35, 0.3, 400, 7000)
impact(24.35, 0.7, 0.8)
tile_rs = np.random.default_rng(3)
for c in range(7):
    for r in range(5):
        d = np.hypot(c - 3, (r - 2) * 1.2)
        tick(24.32 + d * 0.085 + 0.08, tile_rs.uniform(1800, 3600), 0.03, 0.02, pan=(c - 3) / 4)
prev = 0
for i in range(1, 36):  # counter 0 -> 35 (outCubic over 24.95..26.5)
    tc = 24.95 + (1 - (1 - i / 35) ** (1 / 3)) * 1.55
    tick(tc, 2200 + i * 20, 0.035, 0.02)
shing(26.4, 0.12)
whoosh(29.2, 1.0, 0.35, up=True)
# usage
impact(30.0, 0.45, 0.6)
for i in range(1, 30):
    tc = 30.9 + (1 - (1 - i / 30) ** (1 / 3)) * 1.8
    tick(tc, 3000, 0.03, 0.015, pan=0.5)
pent = [74, 76, 78, 81, 83, 86, 88, 90]
for i in range(24):
    pluck(pent[i % len(pent)] + (12 if i >= 16 else 0), 31.2 + i * 0.045, 0.03, pan=-0.6 + 1.2 * i / 23, decay=0.12, send=0.2)
pop(34.25, 600, 1400, 0.16, pan=0.3)
shing(34.6, 0.1, 1.2)
whoosh(39.3, 0.9, 0.3, up=True)
# quota
impact(40.0, 0.4, 0.6)
for k in range(3):
    pop(40.45 + k * 0.15, 400 + k * 80, 900 + k * 100, 0.1, pan=-0.5 + k * 0.5)
bell(86, 43.35, 0.16, dur=1.6, pan=0.5)
bell(79, 43.6, 0.16, dur=2.2, pan=0.5)
for k in range(3):
    pop(44.55 + k * 0.16, 650, 1300, 0.09, pan=-0.4 + 0.4 * k)
whoosh(46.9, 0.9, 0.3, up=True)
# cleanup
impact(47.5, 0.4, 0.6)
for i in range(1, 47):
    tc = 48.0 + (1 - (1 - i / 46) ** (1 / 3)) * 2.6
    tick(tc, 2800 + i * 10, 0.028, 0.015, pan=-0.4)
for i in range(5):
    pop(48.1 + i * 0.22, 500 + 60 * i, 1000 + 80 * i, 0.07, pan=0.4)
pop(48.3, 450, 1200, 0.12, pan=0.6)
riser(50.0, 52.5, 0.4)
# montage + finale
riser(55.0, 57.5, 0.7, 200, 11000)
impact(57.5, 1.1, 1.6)
shimmer(57.55, 0.1, notes=(78, 81, 86, 90, 93, 98))
SFX = False
for m, tb in ((86, 57.5), (81, 58.75), (90, 59.375), (91, 60.0), (86, 61.25), (83, 61.875), (81, 62.5), (86, 63.125)):
    bell(m, tb, 0.2, dur=3.0, pan=0.2 * np.sin(tb))
SFX = True
shimmer(60.0, 0.05)
shing(61.2, 0.12, 1.2)

# ------------------------------------------------------------------ mix
tN = np.arange(N) / SR
duck = np.ones(N, np.float32)
for t0, g in kicks:
    i0 = int(t0 * SR)
    seg = tN[i0:i0 + int(0.5 * SR)] - t0
    duck[i0:i0 + len(seg)] *= (1 - min(0.55, 0.42 * g) * np.exp(-seg / 0.11)).astype(np.float32)
music = dry + duckbus * duck

# ping-pong delay (dotted eighth)
dt = int(BEAT * 0.75 * SR)
src = lp(delay, 4500)
for k in range(1, 5):
    g = 0.42 ** k
    music[k % 2, dt * k:] += ((src[0, :N - dt * k] + src[1, :N - dt * k]) * 0.5 * g).astype(np.float32)
    verb[k % 2, dt * k:] += ((src[0, :N - dt * k] + src[1, :N - dt * k]) * 0.2 * g).astype(np.float32)

# section dynamics for the music bed (dB): quiet cold open -> hit -> groove -> breakdown -> montage -> finale
AUTO = [(0, -21), (2.0, -19), (4.4, -15), (4.97, -12), (5.0, -3), (7.5, -4.5), (12.4, -4.5), (12.5, -2), (22.2, -2), (22.5, -8),
        (24.3, -7), (24.4, -1.5), (52.4, -1.5), (52.5, 0), (57.4, 0), (57.5, -0.5), (61.5, -2.5), (65, -6)]
ta, da = zip(*AUTO)
auto = (10 ** (np.interp(tN, ta, da) / 20)).astype(np.float32)
music *= auto
verb *= auto

ir_n = int(3.2 * SR)
it = tt(ir_n)
ir = np.vstack([rs.standard_normal(ir_n), rs.standard_normal(ir_n)]) * np.exp(-it / 0.75)
ir = lp(ir, 6000)
ir[:, :int(0.02 * SR)] = 0
ir /= np.sqrt((ir ** 2).sum(axis=1, keepdims=True))
sends = verb + sverb
wet = np.vstack([signal.oaconvolve(sends[0], ir[0])[:N], signal.oaconvolve(sends[1], ir[1])[:N]])
mix = music + sdry + wet * 0.55

mix = hp(mix, 28)
mix *= 1.15 / np.abs(mix).max()
mix = np.tanh(mix) / np.tanh(1.15)
fade_in = np.clip(tN / 0.3, 0, 1)
fade_out = np.clip((DUR - tN) / 2.2, 0, 1) ** 1.5
mix *= fade_in * fade_out
mix *= 10 ** (-1 / 20) / np.abs(mix).max()
rms = np.sqrt((mix[:, int(5 * SR):int(57 * SR)] ** 2).mean())
print(f"peak -1.0 dBFS, body RMS {20 * np.log10(rms):.1f} dBFS, {DUR:.1f}s")

pcm = (np.clip(mix, -1, 1) * 32767).astype(np.int16).T.copy()
OUT.parent.mkdir(parents=True, exist_ok=True)
with wave.open(str(OUT), "wb") as w:
    w.setnchannels(2)
    w.setsampwidth(2)
    w.setframerate(SR)
    w.writeframes(pcm.tobytes())
print(OUT)
