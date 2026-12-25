---
name: structural-fea-code-design
description: Pure-Rust structural design checks (Eurocode 2 EN 1992-1-1 & ACI 318-19 ULS/SLS flexure, shear, tied column axial, deflection) and native OOXML .xlsx SAF v2.1.0 analytical workbook generation.
---
# Structural FEA & Code Design (Eurocode 2 / ACI 318-19 + SAF v2.1.0 `.xlsx`)

Use this skill when implementing or auditing reinforced-concrete ULS/SLS checks or exporting Nemetschek Structural Analytical Format (SAF v2.1.0) native `.xlsx` workbooks in RevCraft.

## 1. Eurocode 2 (EN 1992-1-1:2004) & ACI 318-19 ULS/SLS Rules

### Material Partial Safety / Strength-Reduction Factors
- **Eurocode 2**: $\gamma_c = 1.50$, $\gamma_s = 1.15$, $\alpha_{cc} = 0.85$ (recommended), $f_{cd} = \alpha_{cc} f_{ck}/\gamma_c$, $f_{yd} = f_{yk}/\gamma_s$, $f_{ctm} = 0.30 f_{ck}^{2/3}$ ($f_{ck} \le 50$ MPa), $\lambda = 0.80$, $\eta = 1.00$.
- **ACI 318-19**: $\phi = 0.90$ (tension-controlled flexure, $\varepsilon_t \ge \varepsilon_{ty} + 0.003$; note 318-19 Table 21.2.2 updated this from fixed $0.005$), $\phi = 0.75$ (shear / spiral column), $\phi = 0.65$ (tied column compression-controlled). $\beta_1 = 0.85$ for $f'_c \le 4000$ psi, reducing by $0.05$ per $1000$ psi to a floor of $0.65$.

### Rectangular Beam ULS Flexure
- **EC2**: $x = \frac{A_s f_{yd}}{\eta f_{cd} b \lambda}$, $z = d - 0.5 \lambda x$, $M_{Rd} = A_s f_{yd} z$, ductility $x/d \le 0.45$, $A_{s,\min} = \max(0.26 \frac{f_{ctm}}{f_{yk}} b d, 0.0013 b d)$, $A_{s,\max} = 0.04 A_c$.
- **ACI 318-19**: $a = \frac{A_s f_y}{0.85 f'_c b}$, $c = a/\beta_1$, $\varepsilon_t = 0.003 \frac{d-c}{c}$, $\phi M_n = \phi A_s f_y (d - a/2)$, $A_{s,\min} = \max(\frac{3\sqrt{f'_c}}{f_y}, \frac{200}{f_y}) b_w d$ (psi).

### Beam ULS Shear
- **EC2 (§6.2.2–6.2.3)**: $k = \min(1 + \sqrt{200/d}, 2.0)$, $\rho_l = \min(A_{sl}/(b_w d), 0.02)$, $v_{\min} = 0.035 k^{3/2} f_{ck}^{1/2}$, $V_{Rd,c} = \max(0.12 k (100 \rho_l f_{ck})^{1/3}, v_{\min}) b_w d$. With vertical links ($1.0 \le \cot\theta \le 2.5$, $z = 0.9 d$, $\nu_1 = 0.6(1 - f_{ck}/250)$): $V_{Rd,s} = \frac{A_{sw}}{s} z f_{ywd} \cot\theta$, $V_{Rd,\max} = \frac{b_w z \nu_1 f_{cd}}{\cot\theta + \tan\theta}$.
- **ACI 318-19 (Table 22.5.5.1)**: Size-effect factor $\lambda_s = \min(\sqrt{2/(1 + d/10)}, 1.0)$ ($d$ in inches). With $A_v \ge A_{v,\min}$: $V_c = 2\lambda\sqrt{f'_c} b_w d$ (or $8\lambda\rho_w^{1/3}\sqrt{f'_c} b_w d$). Without min shear steel: $V_c = 8\lambda_s\lambda\rho_w^{1/3}\sqrt{f'_c} b_w d$. $V_s = \frac{A_v f_{yt} d}{s} \le 8\sqrt{f'_c} b_w d$, $\phi V_n = 0.75 (V_c + V_s)$.

### Short Tied Column ULS Axial & SLS Deflection
- **ACI 318-19 (§22.4.2.1)**: $\phi P_{n,\max} = 0.80 \cdot 0.65 [0.85 f'_c (A_g - A_{st}) + f_y A_{st}]$.
- **EC2 (§9.5.2)**: $N_{Rd} = f_{cd}(A_c - A_s) + f_{yd} A_s$, $A_{s,\min} = \max(0.10 N_{Ed}/f_{yd}, 0.002 A_c)$, $A_{s,\max} = 0.04 A_c$.
- **SLS Deflection**: EC2 §7.4.2 Eqs. (7.16a/b) with $\rho_0 = \sqrt{f_{ck}}/1000$, $K \in \{1.0, 1.3, 1.5, 0.4\}$; ACI 318-19 Table 9.3.1.1 ($L/16, L/18.5, L/21, L/8$).

## 2. Native Binary `.xlsx` SAF v2.1.0 OOXML Writer (Zero Heavy Crates)
- Required worksheets (all names $\le 31$ chars): `Model` (row-oriented key-value: `SAF Version=2.1.0`, `Global coordinate system=Z vertical`, `LCS of cross-section=ZYX`, `System of units=Metric`, `National code=EC-Standard-EN`), `StructuralMaterial`, `StructuralCrossSection`, `StructuralPointConnection`, `StructuralCurveMember`, `StructuralSurfaceMember`, `StructuralPointSupport`, `StructuralLoadCase`.
- Minimal OOXML ZIP parts: `[Content_Types].xml`, `_rels/.rels`, `xl/workbook.xml`, `xl/_rels/workbook.xml.rels`, `xl/styles.xml`, `xl/worksheets/sheet1.xml..sheetN.xml`.
- Use **raw DEFLATE** (`flate2::write::DeflateEncoder`, method `8`, NOT zlib), IEEE 802.3 CRC-32 on uncompressed bytes, standard 32-bit ZIP local/central headers (`PK\x03\x04`, `PK\x01\x02`, `PK\x05\x06`) with forward slashes, and inline strings (`<c r="A1" t="inlineStr"><is><t xml:space="preserve">...</t></is></c>`) + numeric `<v>` cells (no `sharedStrings.xml`, XML-escaped, no formula injection).
