// Makes clip.wav: 15 s of synthetic music, 22.05 kHz mono 16-bit. See README.md.
// Run from this directory: bun generate.ts
const RATE = 22_050;
const SECONDS = 15;

// A small seeded generator (mulberry32), so the clip is always the same.
let state = 63;
const random = () => {
  state = (state + 0x6d2b79f5) | 0;
  let t = Math.imul(state ^ (state >>> 15), 1 | state);
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
  return ((t ^ (t >>> 14)) >>> 0) / 2 ** 32;
};

const samples = new Float64Array(RATE * SECONDS);
const BEAT = RATE / 2; // 120 BPM
for (let beat = 0; beat * BEAT < samples.length; beat++) {
  // Three notes a beat, each with three harmonics and a decay.
  for (let n = 0; n < 3; n++) {
    const hz = 110 * 2 ** (Math.floor(random() * 36) / 12);
    for (let i = 0; i < BEAT; i++) {
      const t = i / RATE;
      const envelope = Math.exp(-3 * t);
      for (let h = 1; h <= 3; h++)
        samples[beat * BEAT + i] +=
          (Math.sin(2 * Math.PI * hz * h * t) * envelope) / h;
    }
  }
}
for (let i = 0; i < samples.length; i++) samples[i] += (random() - 0.5) * 0.02;

const peak = samples.reduce((m, s) => Math.max(m, Math.abs(s)), 0);
const wav = Buffer.alloc(44 + samples.length * 2);
wav.write("RIFF", 0);
wav.writeUInt32LE(36 + samples.length * 2, 4);
wav.write("WAVEfmt ", 8);
wav.writeUInt32LE(16, 16);
wav.writeUInt16LE(1, 20); // PCM
wav.writeUInt16LE(1, 22); // mono
wav.writeUInt32LE(RATE, 24);
wav.writeUInt32LE(RATE * 2, 28);
wav.writeUInt16LE(2, 32);
wav.writeUInt16LE(16, 34);
wav.write("data", 36);
wav.writeUInt32LE(samples.length * 2, 40);
samples.forEach((s, i) => {
  wav.writeInt16LE(Math.round((s / peak) * 0.8 * 32_767), 44 + i * 2);
});
await Bun.write("clip.wav", wav);
