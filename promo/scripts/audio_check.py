"""Loudness-over-time + spectrogram of assets/music.wav -> out/audio.png, with per-section RMS."""
import wave
import numpy as np
import matplotlib
matplotlib.use('Agg')
import matplotlib.pyplot as plt
w = wave.open('assets/music.wav'); sr = w.getframerate()
x = np.frombuffer(w.readframes(w.getnframes()), np.int16).reshape(-1, 2).astype(float) / 32768
m = x.mean(1)
hop = int(sr * 0.05); n = len(m) // hop
rms = np.array([np.sqrt((m[i * hop:(i + 1) * hop] ** 2).mean() + 1e-12) for i in range(n)])
fig, ax = plt.subplots(2, 1, figsize=(16, 7), sharex=True)
ax[0].plot(np.arange(n) * 0.05, 20 * np.log10(rms), lw=.8)
for c in [5, 12.5, 22.5, 24.35, 30, 40, 47.5, 52.5, 57.5]: ax[0].axvline(c, color='r', lw=.6)
ax[0].set_ylim(-60, 1); ax[0].grid(alpha=.3)
ax[1].specgram(m, NFFT=2048, Fs=sr, noverlap=1024, cmap='magma', vmin=-120); ax[1].set_ylim(0, 12000)
plt.tight_layout(); plt.savefig('out/audio.png', dpi=70)
print('clipped', int((np.abs(x) > 0.999).sum()))
for a, b in [(0, 2.5), (2.5, 5), (5, 12.5), (12.5, 22.5), (22.5, 24.35), (24.35, 30), (30, 40), (40, 47.5), (47.5, 52.5), (52.5, 57.5), (57.5, 63)]:
    s = m[int(a * sr):int(b * sr)]
    print(f'{a:5.2f}-{b:5.2f}s RMS {20 * np.log10(np.sqrt((s ** 2).mean())):6.1f} dB')
