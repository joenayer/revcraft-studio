---
name: acoustic-rt60-raytrace
description: Room acoustics reverberation time (Sabine, Eyring-Norris, Arau-Puchades) across 125 Hz–4 kHz octave bands, ISO 3382-1/2 acoustic parameters (EDT, C80, D50), Speech Transmission Index (STI), and BVH geometric ray-tracing reference for RevCraft Wave 9+.
---

# Room Acoustics RT60 & Geometric Ray-Tracing

## 1. Analytical Reverberation Equations (125 Hz – 4 kHz Octave Bands)

For a room of volume $V\,[\text{m}^3]$ and boundary surfaces $i$ with area $S_i\,[\text{m}^2]$ and frequency-dependent absorption coefficient $\alpha_i(f) \in [0, 1]$, let $S = \sum_i S_i$, $A(f) = \sum_i S_i \alpha_i(f)$, and $\bar{\alpha}(f) = A(f) / S$:

- **Sabine (diffuse fields, $\bar{\alpha} < 0.25$)**:
  $$T_{60,\text{Sabine}}(f) = \frac{0.161 \cdot V}{A(f) + 4 m(f) V}$$
- **Eyring–Norris (higher absorption, $\bar{\alpha} \ge 0.25$)**:
  $$T_{60,\text{Eyring}}(f) = \frac{0.161 \cdot V}{-S \ln(1 - \bar{\alpha}(f)) + 4 m(f) V}$$
- **Air Absorption $4m(f)$ (ISO 9613-1 at 20 °C, 50% RH)**: negligible below 1 kHz; $\approx 0.010\,\text{m}^{-1}$ at 2 kHz, $\approx 0.028\,\text{m}^{-1}$ at 4 kHz.

## 2. ISO 3382-1 / ANSI S12.60 & Speech Transmission Index (STI)

- **Classroom / Conference Target (ANSI/ASA S12.60)**: $T_{60} \le 0.6\,\text{s}$ (500–2000 Hz) for spaces $< 283\,\text{m}^3$; $\le 0.7\,\text{s}$ for $283\text{–}566\,\text{m}^3$.
- **Office Open-Plan (ISO 3382-3)**: $T_{60} \approx 0.4\text{–}0.6\,\text{s}$, $D_{2,S} \ge 7\,\text{dB}$.
- **Clarity ($C_{80}$) & Definition ($D_{50}$)**: energy ratio of early ($0\text{–}80\,\text{ms}$ / $0\text{–}50\,\text{ms}$) to late/total impulse response energy.
- **Modulation Transfer Function (MTF) & STI**: IEC 60268-16 modulation reduction $m(F) = [1 + (2\pi F T_{60} / 13.8)^2]^{-1/2} \cdot [1 + 10^{-\text{SNR}/10}]^{-1}$ across 7 octave bands and 14 modulation frequencies ($0.63\text{–}12.5\,\text{Hz}$).

## 3. BVH Specular + Diffuse Ray-Tracing Architecture (Wave 9 Implementation Guide)

- Reuse `revcraft_geom` triangle B-Rep + BVH raycaster with deterministic `SplitMix64` Fibonacci-sphere ray emission.
- At each hit: attenuate energy by $(1 - \alpha_i(f))$ and scatter with coefficient $s_i(f)$ (Lambertian cosine lobe vs. specular reflection).
- Bin receiver sphere intersections into 1 ms energy-time curves (ETC) and compute Schroeder backward integration for `EDT`, `T20`, `T30`, `C80`, `D50`.
