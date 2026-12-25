---
name: mep-network-hardy-cross
description: Pressurized pipe network hydraulics (Todini–Pilati Global Gradient Algorithm, Darcy–Weisbach 3-regime friction, parabolic pump curves, SPD Cholesky) and ASHRAE Handbook Ch. 21 equal-friction HVAC duct sizing (Altshul–Tsal, Huebscher equivalent diameter, velocity caps, critical index run).
---

# MEP Network Hydraulics & ASHRAE Duct Sizing (`mep-network-hardy-cross`)

Use this skill when implementing, verifying, or debugging pressurized piping networks, pump-curve balancing, or HVAC duct-tree sizing in `crates/revcraft-bim/src/mep_network.rs` or via `revcraft mep` / MCP `inspect(mep=...)` / WASM `eval_mep_json`.

## 1. Pressurized Pipe Network Solver (EPANET 2.2 Todini–Pilati GGA)

Prefer the **Todini–Pilati Global Gradient Algorithm (GGA)** over classical loop-by-loop Hardy–Cross because GGA handles arbitrary looped/branched topologies, multiple fixed-head reservoirs, and parabolic pump curves in a single SPD linear system without needing a cycle basis.

### Governing Equations
- **Node continuity**: $A_{21} Q = q$ (for every unknown junction $i$, $\sum Q_{\text{in}} - \sum Q_{\text{out}} = q_i$, where $q_i > 0$ is demand).
- **Link energy**: $h_L(Q_k) = H_{u(k)} - H_{v(k)}$, where:
  - **Pipes (Darcy–Weisbach + minor loss)**:
    $$h_L(Q) = \left(\frac{8 f L}{\pi^2 g D^5} + \frac{8 K_{\text{minor}}}{\pi^2 g D^4}\right) Q |Q|$$
  - **3-regime friction factor** (Swamee–Jain + cubic Hermite transition for smooth $G'(Q)$):
    - Laminar ($\text{Re} < 2300$): $f = 64 / \text{Re}$ (linear regime, $h_L \propto Q$, no division-by-zero at $Q = 0$).
    - Transition ($2300 \le \text{Re} \le 4000$): $C^1$ cubic Hermite interpolation bridging Hagen–Poiseuille and turbulent Swamee–Jain.
    - Turbulent ($\text{Re} > 4000$): Swamee–Jain $f = 0.25 / [\log_{10}(\varepsilon / (3.7 D) + 5.74 / \text{Re}^{0.9})]^2$.
  - **Parabolic pumps** ($H_p(Q) = A - B Q^C$ for $Q \ge 0$, with $A > 0, B > 0, C > 0$):
    - Head loss is negative head gain: $h_L(Q) = -(A - B Q^C)$ and derivative $g_k = \frac{dh_L}{dQ} = B C Q^{C-1} > 0$ (clamped at $Q_{\min}$ to keep $g_k > 0$ and SPD).
- **GGA Newton step** (solved via pure-Rust dense Cholesky $L L^T$):
  1. $A_{\text{sys}} = A_{21} D^{-1} A_{12}$ where $D = \text{diag}(g_k)$ (strictly SPD when every connected component has $\ge 1$ fixed-head reservoir).
  2. Solve $A_{\text{sys}} H^{(k+1)} = -A_{21} D^{-1} (A_{10} H_0 + h_L(Q^{(k)}) - D Q^{(k)}) - q$.
  3. Update flows: $Q^{(k+1)} = Q^{(k)} - D^{-1}(h_L(Q^{(k)}) + A_{12} H^{(k+1)} + A_{10} H_0)$.
  4. Apply EPANET 2.2 check-valve / zero-flow guards and optional step damping if residual grows.
  5. Stop when both $\max_i |r_{\text{mass},i}| \le \epsilon_q$ and $\max_k |Q_k^{(k+1)} - Q_k^{(k)}| / \max(\sum |Q|, 10^{-9}) \le \epsilon_{\text{rel}}$.

### Mandatory Topology Guards
- Reject empty networks, zero-reservoir networks, and any connected component lacking a fixed-head reservoir (`MepNetworkError::NoFixedHeadNode` / `DisconnectedComponent`), and cap dense Cholesky junctions (`MAX_GGA_JUNCTIONS = 2048`).
- Reject non-positive pipe diameter, length, tolerances, or pump parameters cleanly (`Err`, never `panic!`).

## 2. HVAC Duct Tree Sizing (ASHRAE Handbook — Fundamentals, Ch. 21)

- **Equal-friction method** (default target $\Delta p / L = 0.8\text{ Pa/m}$, air $\rho = 1.204\text{ kg/m}^3$, $\nu = 1.516 \times 10^{-5}\text{ m}^2/\text{s}$, galvanized steel $\varepsilon = 0.09\text{ mm}$).
- **Altshul–Tsal friction factor**:
  $$f' = 0.11 \left(\frac{\varepsilon}{D_h} + \frac{68}{\text{Re}}\right)^{0.25}, \quad f = \begin{cases} f' & f' \ge 0.018 \\ 0.85 f' + 0.0028 & f' < 0.018 \end{cases}$$
- **Velocity cap enforcement**: main trunks $\le 7.5\text{ m/s}$, branches $\le 4.5\text{ m/s}$ (overrideable via `DuctSizingOptions`).
- **Rectangular equivalence (Huebscher equation)** with aspect ratio $AR \le 4$:
  $$D_e = \frac{1.30 (a b)^{0.625}}{(a + b)^{0.25}}$$
  Snap dimensions to standard 25 mm (1 in) sheet-metal increments (`increment_mm = 25.0`) while honoring velocity and aspect-ratio limits.
- **Critical index run & fan static pressure**:
  - Sum straight friction loss + fitting dynamic loss ($C_0 \cdot \frac{1}{2}\rho V^2$) + terminal pressure drop along every root-to-leaf path.
  - Identify the **critical index run** (maximum total pressure loss $P_{t,\text{fan}}$), compute balancing damper $\Delta P_{\text{damper}}$ on all non-critical paths, and report $P_{s,\text{fan}} = P_{t,\text{fan}} - P_{v,\text{outlet}}$.

## 3. Verified CI Benchmarks (Must Stay Green)

1. **2-Loop 8-Pipe Water Network** (`R1 = 210 m`, `L = 1000 m`, `ε = 0.26 mm`): converges in $\le 10$ iterations with `J7 = 186.877 m`, `P1 = 0.3111 m³/s`, `P8 = 0.01164 m³/s`, mass residual $< 10^{-9}\text{ m}^3/\text{s}$.
2. **1-Loop Parabolic Pump Network** (`R0 = 100 m`, $H_p = 60 - 2000 Q^2$): `J1 = 147.200 m`, `PUMP1 = 0.0800 m³/s`, `P3 = -0.000139 m³/s`.
3. **3-Branch ASHRAE Duct Tree** (`0.8 Pa/m`, $P_{\text{term}} = 25\text{ Pa}$): critical run `M1 -> M2 -> B3`, $P_{t,\text{fan}} = 86.40\text{ Pa}$, $P_{s,\text{fan}} = 66.97\text{ Pa}$.
