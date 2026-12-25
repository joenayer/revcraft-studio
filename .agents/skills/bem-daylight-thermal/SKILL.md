---
name: bem-daylight-thermal
description: Building Energy Modeling (ISO 13790 / ISO 52016-1 monthly & annual heat balance), NYCECC 2020 / ASHRAE 90.1-2022 Zone 4A envelope compliance, and BRE/CIBSE split-flux Daylight Factor screening in RevCraft.
---

# Building Energy Modeling (BEM) & Split-Flux Daylight

## 1. ISO 13790 / ISO 52016-1 Monthly Heat Balance

- **Transmission Heat Transfer Coefficient ($H_{\text{tr}}$, W/K)**:
  $$H_{\text{tr}} = \sum_i A_i U_i + \sum_k l_k \Psi_k$$
- **Ventilation Heat Transfer Coefficient ($H_{\text{ve}}$, W/K)**:
  $$H_{\text{ve}} = \rho c_p \cdot V \cdot \frac{\text{ACH}_{\text{mech}}(1 - \eta_{\text{HR}}) + \text{ACH}_{\text{inf}}}{3600}, \quad \rho c_p = 1200\,\text{J/(m}^3\cdot\text{K)}$$
- **Time Constant & Gain/Loss Utilization Factor**:
  $$\tau = \frac{C_m}{3600 (H_{\text{tr}} + H_{\text{ve}})}, \quad a = a_0 + \frac{\tau}{\tau_0} \quad (a_0 = 1.0, \tau_0 = 15.0\,\text{h})$$
  - Heating gain utilization $\eta_{H,\text{gn}}(\gamma_H)$ with $\gamma_H = Q_{\text{gn}} / Q_{H,\text{ht}}$:
    - $\gamma_H > 0, \gamma_H \neq 1$: $\frac{1 - \gamma_H^a}{1 - \gamma_H^{a+1}}$; $\gamma_H = 1$: $\frac{a}{a+1}$; $\gamma_H \le 0$: $1.0$.
  - Cooling loss utilization $\eta_{C,\text{ls}}(\lambda_C)$ with $\lambda_C = Q_{C,\text{ht}} / Q_{\text{gn}}$: same algebraic form.
- **Monthly Heating & Cooling Needs (kWh)**:
  - $Q_{H,\text{nd}} = \max(0, Q_{H,\text{ht}} - \eta_{H,\text{gn}} Q_{\text{gn}})$
  - $Q_{C,\text{nd}} = \max(0, Q_{\text{gn}} - \eta_{C,\text{ls}} Q_{C,\text{ht}})$
- **EUI Unit Conversion**: $1\,\text{kWh/(m}^2\cdot\text{yr)} = 0.316998\,\text{kBtu/(ft}^2\cdot\text{yr)}$.

## 2. Prescriptive Envelope Compliance (Climate Zone 4A — NYC / Brooklyn)

- **IP-to-SI Conversion**: $U_{\text{SI}}\,[\text{W/(m}^2\cdot\text{K)}] = 5.6782633411 \times U_{\text{IP}}\,[\text{Btu/(h}\cdot\text{ft}^2\cdot^\circ\text{F)}]$.
- **NYCECC 2020 Table 5.5-4 (Nonresidential Commercial, Zone 4A)**:
  - Roof (insulation above deck): $U \le 0.032\,\text{IP} = 0.1817\,\text{W/(m}^2\cdot\text{K)}$
  - Wall (steel-framed): $U \le 0.055\,\text{IP} = 0.3123\,\text{W/(m}^2\cdot\text{K)}$
  - Fixed vertical fenestration: $U \le 0.36\,\text{IP} = 2.0442\,\text{W/(m}^2\cdot\text{K)}$, $\text{SHGC} \le 0.36$
  - Window-to-Wall Ratio (WWR): $\le 40\%$ prescriptive cap.
- **ASHRAE 90.1-2022 Zone 4A**: Roof $U \le 0.032\,\text{IP}$, Wall (steel-framed) $U \le 0.064\,\text{IP}$ ($0.3634\,\text{W/(m}^2\cdot\text{K)}$), Fixed fenestration $U \le 0.38\,\text{IP}$ ($2.1577\,\text{W/(m}^2\cdot\text{K)}$), $\text{SHGC} \le 0.36$, WWR $\le 40\%$.

## 3. BRE / CIBSE Split-Flux Average Daylight Factor

$$DF_{\text{avg}} = \frac{\sum_j T_j \cdot A_{w,j} \cdot \theta_j \cdot M_j}{A_{\text{tot}} \cdot (1 - R^2)} \times 100\%$$
where $T_j$ is visible transmittance, $A_{w,j}$ is net glass area, $\theta_j$ is visible sky angle in degrees ($\approx 90^\circ$ unobstructed), $M_j$ is maintenance factor, $A_{\text{tot}}$ is total interior room surface area, and $R$ is area-weighted mean surface reflectance.
- **CIBSE / BREEAM Bands**: `< 2%` Electric-Dominated, `2%–5%` Daylit (target), `> 5%` Glare/Overheat Risk.

## 4. RevCraft CLI / MCP / WASM Surface

- CLI: `revcraft bem <SCRIPT.rcp|.ifc> [--preset nycecc2020|ashrae901] [--strict] [--format md|json]`
- MCP: `inspect(bem="md"|"json")`
- WASM: `eval_bem_json(script, preset)`
