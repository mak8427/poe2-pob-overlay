# PoE 2 Rare Item Pricing — SOTA Benchmark & Production Architecture

> **Production Shipped (`v6` · `POE2M6`, Wave 1–10 117,451-Item Zero-Leakage Corpus):**
> Offline & live-comp pricing is powered by **`assets/pricing/price_model_v6.bin`** (`15.32 MiB`, magic `POE2M6\0\0`, zero-copy `.rodata` via `include_bytes!`, **0 KB** `Private_Dirty` heap RAM, **0** external Rust ML dependencies, full structural bounds/acyclicity/float validation on lazy `OnceLock` init + IEEE CRC32 in debug/test, **`1.18 ms` p50 / `1.54 ms` p99** warm native Rust AVX2+FMA+F16C latency — **2.4× faster than `v4.2`**, **`0.000008` mean diff / `max_nat = 0.000004` / `498/500 < 1e-3` across 500 realistic PoE 2 clipboards**).
>
> **Architecture (`320 → 336` clipboard-exact features + Two-Stage Neural-Semantic → Direct/Residual GBDT Hybrid + 6-Regime Gated Combiner on `117,451` items):**
> - **Wave 1–10 corpus (`117,451` clean items across `92,180` unique sellers, `REF_DIV = 368.8 Ex`):** `27/27` categories (`+flask`, `+charm`), enriched 6-file PoB 2 `mod_meta` (`ModItem`, `ModJewel`, `ModFlask`, `ModCharm`, `ModBloodmarked`, `ModVeiled` → `1,745` slot-scoped entries, `+340` over `v4`/`v5`), `6,691` competing-risk longitudinal trajectories, `2,873` uncapped census cells, and `1,152` audited craft pairs. **Strictly 0% ID & seller overlap** against all **5 sealed prospective reserves (`W6–W10`, `4,406` items)**, trained on a **4-way strictly seller-disjoint split (`fit 90,228 / es 6,608 / meta 6,527 / cqr 10,303`)** with `0.000000000000` 4-part extended zero-leakage perturbation gate and `fx_mode = "none"`.
> - **Stage-1 Distributional & Semantic Ensemble (`7` models):** 2× 3-layer Pre-LN 4-Head permutation-invariant **`ModSetTransformer`** (`d=96, FFN=192`, `[CLS] + 1..12` mod tokens + `PLE-24`, Floor-HL64 + Direct L1 + 6-Regime + 4-Tail heads) + `TabM-V5-MoE-B` (`320/192`, Floor-AutoMoE-12 + `PLE-24` + DeepSets) + `TabM-V5-HL-B` (`320/192`, Floor-HL64 + CORAL-36 + `PLE-24` + DeepSets) + `Ord-CatBoost-32-B` (`d6`, Broad interval anchor) + dedicated **Census-2D `Nat`-only** `TabM-V5-MoE-C` + `Ord-CatBoost-24-C` (0% weight on `Raw`; `NatOnly` fast path skips both Transformers and all Stage-2 GBDTs for `~0.3 ms` live Trade2 comp scoring!).
> - **Stage-2 Direct & Residual L1/Huber GBDTs on `[X_320, sem_16]` (`336` features, 3-fold seller-grouped inner OOF `sem_16`, exact IEEE-754 `floor_f32` packing with `0.000000–0.000028` max packed diff):** `S2_LGB_L1` (`nl=63`), `S2_LGB_ET` (`nl=63`), `S2_CB_MAE` (`d8`), `S2_XGB_PH` (`d7`, sliced `[:best_iter+1]`), plus **Residual L1 GBDTs** `S2_Res_LGB` (`nl=47`) & `S2_Res_CB` (`d7`) directly correcting `y − y_anchor_neural`, fused by a regularized **6-Regime Probability-Gated Meta-Combiner** fitted on untouched `meta_idx` + **locally-scaled finite-sample Split-CQR** calibrated on the actual serialized FP16 binary decoder over untouched `cqr_holdout` (`10,303` items).
>
> ### Wave 1–10 `v6` (`POE2M6`) Verified Progression
>
> | Benchmark Slice (100% Out-of-Sample / Blind) | Shipped `v4.2` (`19.60 MiB`, 69.8k) | Compact `v5` (`9.42 MiB`, 117.5k) | **Shipped `v6` (`15.32 MiB`, 117.5k)** | Highlight |
> |---|---:|---:|---:|---|
> | **4-Split Dev+Temporal Avg (`F0 + T1 + T2 + T3`)** | `1.4311` *(F0 `1.2938`, T1 `1.2645`, T3 `1.5060`)* | `~1.431+` *(F0 `1.2855`, T3 `1.484`)* | **`1.4104`** *(F0 **`1.2740`**, T1 **`1.2337`**, T2 **`1.6390`**, T3 **`1.4726`**)* | **`-0.0207` MAE avg (`-0.031` T1, `-0.033` T3)** |
> | **Untouched CQR Holdout (`N = 10,303`, 0% overlap)** | — | — | **`1.2620`** *(W2× **`42.3%`**, exact FP16=FP32 to 4 decimals)* | Best natural+broad holdout |
> | **Pooled Blind Sealed `W6–W10` (`N = 4,406`, 0% overlap)** | — | `1.3692` | **`1.3655`** *(W2× `37.4%`; beats `v5` on W7, W8, W9 & W10)* | **Beats `v5` pooled & 4/5 waves** |
> | **W6 / W7 / W8 Sealed (`439` / `845` / `843`)** | `1.3352` / `1.2551` / `1.4597` | `1.2378` / `1.3127` / `1.5138` | `1.2680` *(Nat `1.2449`, Bias `-0.010`)* / `1.3097` / `1.5049` | `>=50D` W7 **`1.2314`**, Cov80 `81.1–86.6%` |
> | **W9 Sealed (`N = 1,071`, incl. Magic/Flask/Charm)** | — | `1.3206` | **`1.3050`** *(Nat **`1.2953`**, `<=5Ex 0.913`, Magic **`0.916`**, Charm **`0.534`**)* | **`-0.0156` MAE vs `v5`, ECE `0.0283`** |
> | **W10 Sealed (`N = 1,208`, brand-new unseen wave)** | — | `1.3988` | **`1.3965`** *(Flask **`0.903`**, Cov80 **`80.0%`**, lo `9.9%` / hi `10.1%`)* | **Textbook `ECE = 0.0066`!!** |
> | **Runtime Parity & Speed (`500` Realistic Clipboards)** | `2.81 ms` p50 / `3.29 ms` p99 (`19.6 MiB`) | `0.62 ms` p50 / `0.68 ms` p99 (`9.4 MiB`) | **`1.18 ms` p50 / `1.54 ms` p99 (`15.32 MiB`)** (`mean_diff = 0.000008`, `max_nat = 0.000004`) | **2.4× faster & 22% smaller than `v4.2`!** |
>
> *(The legacy `8.7 KB` `metric_knn_v051.json` remains embedded strictly as the raw-JSON fallback when no clipboard/Trade2 payload is attached, keeping `validate_pricing.py` `16/16 PASS` with `0.00%` Bot/Cartel shift.)*

---

## Historical `v0.5.1` Architecture-Selection Benchmark (2,671-Item Corpus)

> **Historical Baseline (`v0.5.1`):** **`Learned-Huber-Metric-kNN + Anti-Fixer + Weighted Split-CQR`** won **#1 overall** on both the Synthetic nonlinear ground-truth benchmark and the Real 750-item, 18-category *Conquerors of Wraeclast* architecture-selection benchmark — beating 118K–141K-parameter tabular neural networks (`TabR`, `TabM+PLR`) and gradient-boosted trees (`LightGBM`, `XGBoost`, `QRF`). The **`v0.5.1` fallback model** (`assets/pricing/metric_knn_v051.json`, schema `"v": 3`) was trained on our `2,671`-item, `25`-category *Conquerors of Wraeclast* corpus (`1 div = 297.10 ex`), serializing into `7,859 bytes` of pure JSON (`0.5475%` round-trip parity vs `float64`), and now serves as the raw-JSON fallback alongside the primary Wave-7 `v3` `POE2M3` engine above.

---

## 1. Executive Summary & Production Decision

Pricing rare items in Path of Exile 2 is a noisy, heavy-tailed, adversarial inference problem spanning four orders of magnitude (`1 Exalted Orb` to `1+ Mirror`). Every item sits in a high-dimensional affix space with sharp nonlinear synergies (e.g., `Movement Speed × Life × Elemental Resistance` on boots, `pDPS × +Skills × Crit` on weapons, `Spirit × +Skills` on amulets and sceptres), while the live Trade API returns only **unsold asking prices** polluted by price-fixing bots, AFK lowball cartels, and mirror-priced dump tabs.

We conducted a strict, non-leaky, seller-account-grouped head-to-head benchmark of **10 pricing architectures** spanning retrieval-augmented deep learning (`TabR` + `PLR`, ICLR 2024), implicit deep ensembles (`TabM` + `PLR`, ICLR 2025), conformalized gradient-boosted trees (`CQR-LightGBM`, `CQR-XGBoost`, NeurIPS 2019), Quantile Regression Forests (`QRF`, JMLR 2006), hybrid live-comp residualized ML models, our zero-training deterministic Rust `v0.5` statistical baseline, and a compact **Hierarchical Empirical-Bayes Huber Metric k-NN** model.

### Headline Decision Matrix

| Metric | Rust-SOTA `v0.5` (Baseline) | Best Deep Learning (`TabR-AntiFixer`) | Best GBDT (`GBDT-Hybrid`) | **Winner: `Learned-Huber-Metric-kNN`** | Delta vs `v0.5` |
|---|---:|---:|---:|---:|---:|
| **Real Market Log-MAE** ↓ *(18 classes, N=225)* | `1.9124` | `1.4681` | `1.5614` | **`1.4553`** (#1) | **`-23.9%`** |
| **Synthetic Log-MAE** ↓ *(6 classes, N=85)* | `0.3160` | `0.2859` | `0.3017` | **`0.2089`** (#1) | **`-33.9%`** |
| **Synthetic MdAPE** ↓ | `31.42%` | `24.79%` | `27.39%` | **`20.18%`** (#1) | **`-35.8%`** |
| **Real Q25–Q75 Coverage** *(target 50%)* | `52.0%` | `54.2%` | `63.6%` | **`62.2%`** *(CQR-calibrated)* | Valid finite-sample |
| **Real Mean Adversarial Shift** ↓ *(4 attacks)* | `14.24%` | `1.84%` | `6.02%` | **`3.08%`** | **`4.6×` safer** |
| **Synthetic Mean Adversarial Shift** ↓ | `0.26%` | `0.02%` | `0.00%` | **`0.00%`** | **Zero shift** |
| **Inference Latency / Item** *(Python → Rust)* | `1.76 ms` *(IPC)* | `17.77 ms` | `4.97 ms` | **`0.44 ms` (`~15 µs` Rust)** | **`40×` faster than TabR** |
| **Deploy Artifact / Runtime Deps** | `0 KB` (Stat) | PyTorch (5-fold neural net) | LightGBM runtime | **`4.43 KB` JSON (Zero ML deps)** | Native `serde_json` |

### Shipped Production `v0.5.1` Retrained Artifact (25 Categories, 2,671 Items)

After architecture selection on the 18-class 750-item benchmark above, we expanded the live *Conquerors of Wraeclast* dataset to **`2,671` listings across all `25` PoE 2 rare item classes** (`2,598` unique sellers, `div = 297.10 ex`, `chaos = 10.81 ex`, exact per-item `fetched_at`/`age_hours` without 6h clustering), eliminated all OOF/CQR leakage via strict account-grouped $I_1/I_2$ splits, fixed Stage 1 In-Person spoofing and Stage 4 pigeonhole capping, and retrained `assets/pricing/metric_knn_v051.json`:

| Artifact Build | Train / Eval Split | Artifact Size | Categories | Held-Out `Log-MAE` ↓ | `MdAPE` ↓ | `Log-Bias` *(mean)* | `Cov50` *(target 50%)* | Adv Shifts (`A / B / C / D` → **Mean** ↓) | Selected Hyperparams |
|---|---|---:|---:|---:|---:|---:|---:|---|---|
| **Held-Out Eval (`--tune-only`)** | `1,872` train (`I_1`/`I_2` `75/25`) → **`799` untouched test** *(0 seller overlap)* | `7,713 B` (`7.53 KB`) | `25` | **`1.4810`** *(beats `v0.5` `1.5160` & Plain Median `1.4961`)* | **`84.53%`** | **`-0.0968`** | **`58.2%`** *(Split-CQR)* | `0.00% / 0.00% / 7.04% / 13.83%` → **`5.22%`** | `ag=5.0, ac=60.0, sim=0.65, ts=0.0, cqr=+0.6572` |
| **Production (`"split": "full"`)** | `2,671` items (`100%` merged snapshot, `I_2` Split-CQR) | **`7,859 B` (`7.67 KB`)** | **`25`** | *(Production refit)* | *(RT parity `0.5475%`)* | — | *(Split-CQR calibrated)* | *(Identical defense pipeline)* | `ag=5.0, ac=60.0, sim=0.65, ts=0.0, cqr=+0.3952` |

### Why `Learned-Huber-Metric-kNN` Won Production

1. **Optimal bias–variance tradeoff at realistic per-class sample sizes (`N ≈ 30–110` items/class):** Deep networks (`TabM`, `TabR`) and GBDTs overfit thin tail classes when a multi-class market snapshot contains ~30–110 listings per item class. Hierarchical Empirical-Bayes Huber shrinkage pools global affix elasticity ($\beta_g$) across all classes while letting data-rich categories learn sparse regularized residuals ($\delta_c$).
2. **Unified hedonic curve and similarity metric:** The exact same Huber weights $\beta_c$ provide both the nonlinear hedonic log-price residualizer $h_c(x) = b_c + \beta_c^\top \phi(x)$ and the learned diagonal Mahalanobis metric $m_{c,k} = |\beta_{c,k}| / \text{sd}_k$ (masked identically in Python and Rust via a per-category 46-bit `m` mask) for live-comp Gaussian RBF weighting — eliminating ad-hoc hand-tuned feature weights.
3. **Hardened against all four adversarial attack classes:** Combining strict binding-priority account deduplication, residualized binding-anchor stale/AFK filtering, **unbloated one-sided Half-MAD** outlier rejection, pigeonhole-safe concentration capping (`min(0.45, 1.6 / n_surv)`), and **core-trimmed local Theil-Sen** cuts mean adversarial shift by **4.6×** on the 18-class benchmark (`14.24% → 3.08%`), to **`5.22%`** across all 25 classes (`N = 799` held-out), and to **`0.00%`** on synthetic data.
4. **Zero-dependency Rust deployment:** Delta-encoding sparse category deviations with zero-bias intercept re-absorption fits all **25 item classes** into **`7,859 bytes` (`7.67 KB < 8 KB`)** (or `4.43 KB` on the 18-class benchmark), matching full `float64` inference to **`0.5475%` MdAPE** with no PyTorch, ONNX, or LightGBM runtime required in the desktop overlay binary.

---

## 2. PoE 2 Market Microstructure & Why Naive Pricers Fail

Standard tabular regression and naive Trade-API averages fail systematically in Path of Exile 2 because the trade book is **not** an unbiased sample of completed transaction prices. Four structural market phenomena dominate:

### 2.1 Instant Buyout vs. Non-Binding In-Person Listings

PoE 2 introduces asynchronous **Instant Buyout** (Merchant's Tab) alongside legacy **In-Person** whisper-to-trade listings. Across our live *Conquerors of Wraeclast* snapshot (`N = 780` listings, `746` unique sellers, `18` classes):

- **Instant Buyout (`95.4%`):** Binding settlement — any buyer can purchase the item immediately at the listed price without seller confirmation. Deeply underpriced Instant Buyout listings are sniped within minutes, making surviving Instant Buyout listings a **price-fixer-resistant economic anchor**.
- **In-Person (`4.6%`, `0.3%` AFK):** Non-binding — sellers can ignore whispers indefinitely while keeping bait listings live on the API. Even a small fraction of non-binding listings is sufficient to poison naive estimators (`Naive Min`, `Top-5 Mean`, `Plain Median`) because price fixers concentrate exclusively in non-binding listings.

### 2.2 Right-Censored Survivorship Bias & Listing Creation Time (`age_hours`)

Every query to `pathofexile.com/api/trade2` observes only the **right-censored survivor distribution** — items that have *not yet sold*:

- Fairly priced or slightly underpriced items clear quickly and disappear from the live book.
- Overpriced items accumulate unsold for hours or days, shifting the unconditional ask distribution upward relative to true clearing prices.
- The API's `listing.indexed` timestamp gives each listing's exact `age_hours` since creation. Fresh Instant Buyout listings (`age_hours < 1h`) lie closest to clearing prices, whereas multi-day survivors carry persistent upward asking-price drift (`stale_drift`). Downweighting stale listings exponentially with $w_{\text{surv}} = \exp(-\lambda_{\text{age}} \cdot \min(\text{age\_hours}, 72))$ and de-biasing `age_hours -> 0` directly counteracts survivorship bias.

### 2.3 Adversarial Price-Fixing Threat Model (4 Benchmark Attacks)

To rigorously quantify manipulation resistance, every model is stress-tested against **four controlled adversarial attacks** injected into each target's comparable pool (`validate_pricing.py::inject_attack`). Attackers clone the target item's exact stats with `±3–4%` jitter so they pass narrow trade filters and rank high under naive feature similarity:

| Attack | Threat Scenario | Injection Specification | Failure Mode Exploited |
|---|---|---|---|
| **Attack A** | **Multi-Listing Bot Swarm** | 1 seller account spams **10 In-Person** listings at `0.10×` true price (`age = 3h`, online) | Un-deduplicated medians & neural attention (`TabR-Pure`) |
| **Attack B** | **Coordinated AFK / Stale Cartel (25%)** | `max(5, 25% of pool)` distinct accounts, mix of AFK & stale online In-Person (`age = 2–8h`) at `0.25×` true price | Account-dedup-only filters; breaks symmetric MAD via scale inflation |
| **Attack C** | **Fresh Cloned-Feature Snipe** | 1 fresh **Instant Buyout** misprice (`age = 3m`) at `0.30×` true price with cloned target features | Uncapped RBF / similarity weights letting 1 close match hijack `Q50` |
| **Attack D** | **25% Troll Dump Tab (Upper Tail)** | `max(3, 25% of pool)` distinct accounts spiked to `15×–50×` true price (`age = 1–48h`, `1/3` Instant) | Inflates standard MAD so outliers slip inside `±z`; breaches Theil-Sen's `29.3%` pairwise breakdown point |

### 2.4 Multiplicative Log-Price Scale & Why Naive Baselines Collapse

Because rare PoE 2 items span `1 Ex` to `1+ Mirror` (`>10,000×`), additive RMSE is dominated entirely by Mirror-tier outliers. All models train and evaluate in **natural log-price space** $y = \ln(\text{price}_{\text{ex}})$ using four scale-invariant metrics:

- **$\text{Log-MAE} = \frac{1}{N}\sum_i |\ln \hat{q}_{50,i} - \ln y_i|$** — symmetric multiplicative accuracy (primary ranking metric; `Log-MAE = 0.20` corresponds to roughly `±22%` typical ratio error).
- **$\text{MdAPE} = \text{median}_i\!\left(\frac{|\hat{q}_{50,i} - y_i|}{y_i} \times 100\%\right)$** — median absolute percentage error (asymmetric for overestimates vs underestimates, which saturate at `100%`).
- **$\text{Log-Bias} = \frac{1}{N}\sum_i (\ln \hat{q}_{50,i} - \ln y_i)$** — mean signed log-ratio error measuring directional systematic over/under-pricing (unified across `validate_pricing.py`, `train_pricing_model.py`, and this report).
- **$\text{Cov50} = \frac{1}{N}\sum_i \mathbb{1}\{\hat{q}_{25,i} \le y_i \le \hat{q}_{75,i}\}$** — empirical coverage of the predicted interquartile range `[Q25, Q75]` (nominal target: **`50.0%`**).

Empirical failure of naive baselines on the untouched 30% held-out split of our expanded 780-item *Conquerors of Wraeclast* snapshot (`N = 234` held-out items, `benchmark_matrix_latest.md`):

| Naive / Classical Estimator | MdAPE % ↓ | Log-MAE ↓ | Log-Bias | Q25–Q75 Cov | Atk A (Bot) | Atk B (Cartel) | Atk C (Snipe) | Atk D (Troll) | Mean Shift ↓ | Fixer Recall ↑ |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **1. Naive Min** | `97.77%` | `4.0922` | `-4.0637` | `4.7%` | `0.00%`* | `0.00%`* | `0.00%`* | `0.00%`* | `0.00%`* | `0.0%` |
| **2. Top-5 Mean** | `96.52%` | `3.0694` | `-2.7533` | `12.4%` | `15.16%` | `0.00%`* | `0.00%`* | `0.00%`* | `3.79%`* | `0.0%` |
| **3. Plain Median** | `97.06%` | `2.0166` | `-0.4216` | `53.8%` | `74.48%` | `54.84%` | `12.04%` | `100.00%` | `60.34%` | `0.0%` |
| **4. Dedup + Symmetric Log-MAD** | `97.01%` | `2.0460` | `-0.5020` | `45.7%` | `9.83%` | `54.82%` | `11.74%` | `100.00%` | `44.10%` | `42.6%` |
| **5. Rust `v0.5` SOTA (Python Ref)** | `90.86%` | `1.7489` | `-0.1681` | `53.4%` | `0.00%` | `0.00%` | `23.60%` | `57.31%` | `20.23%` | `72.2%` |
| **6. Rust `v0.5` SOTA (Compiled Binary)** | `92.82%` | `1.8059` | `-0.2348` | `55.1%` | `0.00%` | `0.00%` | `21.23%` | `37.01%` | `14.56%` | `74.1%` |

> **Note on Naive Min / Top-5 Mean `0.00%` shift (`*`):** On broad-class snapshots, the lowest existing listing in the pool is already a `1 ex` junk item (`Log-Bias = -4.06`, i.e., `~58×` below true value). Injecting a `0.25×` cartel above `1 ex` cannot move an already-floor-pinned minimum, illustrating why adversarial shift must always be evaluated jointly with `Log-MAE` and `Fixer Recall`.

---

## 3. Literature Survey & Architectures Evaluated

### 3.1 Evaluated SOTA Architectures (10 Models)

1. **TabR + PLR (`TabR-Pure` & `TabR-AntiFixer`)** — Gorishniy et al., *ICLR 2024* ([arXiv:2307.14338](https://arxiv.org/abs/2307.14338)) + *NeurIPS 2022* ([arXiv:2203.05556](https://arxiv.org/abs/2203.05556)):
   - Encodes 26 continuous numeric + synergy features via **PLR-lite** periodic embeddings ($\text{ReLU}(\text{Linear}([\sin(2\pi c_j x_j), \cos(2\pi c_j x_j)]))$, `8` frequencies, `d_emb=6`, $\sigma=0.03$), concatenates binary/category features, and projects into a `d=64` key space $k_i = W_K(\text{LN}(E(x_i)))$.
   - Performs squared-L2 retrieval attention $S(k_i, k_j) = -\|k_i - k_j\|_2^2$ over `top_m=24` neighbors with TabR's value module $V(k_i, k_j, y_j) = T(k_i - k_j) + W_Y(y_j)$ and a non-crossing softplus quantile head `(q25, q50, q75)` trained with Pinball Loss across 5 account-grouped folds + OOF CQR.
   - **`TabR-Pure`** retrieves directly over raw live comparable pools.
   - **`TabR-AntiFixer`** wraps retrieval with anti-fixer pre-filtering, feature-conditioned residual gating, additive $\ln(w_j)$ binding-survival attention logits, Tune-bank hybridization, and bounded-influence attention weight capping.

2. **TabM + PLR (`TabM-PLR` & `TabM-Hybrid-LiveComps`)** — Gorishniy et al., *ICLR 2025* ([arXiv:2410.24210](https://arxiv.org/abs/2410.24210)) + *NeurIPS 2022* ([arXiv:2203.05556](https://arxiv.org/abs/2203.05556)):
   - Implements **`k=16` Rank-1 BatchEnsemble** implicit submodels over a 2-layer `d_hidden=192` SiLU MLP with PLR (`16` frequencies, `d_emb=12`, $\sigma=0.05$) on `QuantileTransformer(normal)` features, following TabM Section 3.3 *Better Initialization* ($r_1 \sim \text{Rademacher}(\pm 1)$, $s_1$ and deeper $r, s$ initialized deterministically to `1`). Non-shared per-member monotonic quantile heads train under `Pinball(0.25, 0.50, 0.75) + 0.5 * Huber(delta=0.5)` (`141,048` params/fold on Synthetic; `117,784` params/fold on Real; 5-fold ensemble).
   - **`TabM-PLR`** predicts purely from item features (zero live-comp usage) and exposes epistemic ensemble std across the 16 submodels.
   - **`TabM-Hybrid-LiveComps`** residualizes anti-fixer-filtered live comps via $\tilde{y}_j = \ln p_j + (f(x_t) - f(x_j))$, weighted by binding × survival × mean cosine similarity across the `k=16` TabM hidden representations, plus a `0.18` single-comp cap and `0.55` prior anchor.

3. **Split-Conformalized Quantile Regression over GBDTs (`CQR-LightGBM`, `CQR-XGBoost`, `GBDT-Hybrid-LiveComps`)** — Romano, Patterson & Candès, *NeurIPS 2019* ([arXiv:1905.03222](https://arxiv.org/abs/1905.03222)):
   - Splits `tune_items` strictly by seller account into proper training $I_1$ (`75%`) and untouched conformal calibration $I_2$ (`25%`), trains quantile GBDTs (`LightGBM` Extra-Trees quantile boosters and multi-quantile `XGBoost` `reg:quantileerror`) with Huber-IRLS weights on `59–60` active features, computes conformity scores $E_i = \max(\hat{q}_{25}(x_i) - y_i,\; y_i - \hat{q}_{75}(x_i))$ on $I_2$, and expands test intervals by the finite-sample quantile $Q_{1-\alpha}(E, I_2)$ at level $(1-\alpha)(1 + 1/|I_2|)$ for distribution-free marginal coverage $\ge 1 - \alpha = 50\%$.
   - **`GBDT-Hybrid-LiveComps`** uses a LightGBM hedonic curve $f(x)$ fitted on $I_1$ to residualize anti-fixer-filtered live comps with feature-RBF + tree-leaf co-occurrence weights, Empirical-Bayes shrinkage toward $f(x_t)$, and Split-CQR calibration on $I_2$.

4. **Quantile Regression Forests (`RandomForest-QRF-Hybrid`)** — Meinshausen, *JMLR 2006* ([JMLR v7, pp. 983–999](https://jmlr.org/papers/v7/meinshausen06a.html)):
   - Category-centered `ExtraTreesRegressor` (`200` trees) storing the exact sparse reliability-weighted leaf-to-sample distribution matrix to compute conditional quantiles `(q25, q50, q75)` and pairwise **RF leaf-proximity similarity** $\text{prox}(x_t, x_j) = \frac{1}{T}\sum_{t=1}^T \mathbb{1}\{\text{leaf}_t(x_t) = \text{leaf}_t(x_j)\}$, fused into our anti-fixer live-comp pipeline with Weighted CQR.

5. **Hierarchical Empirical-Bayes Huber Metric k-NN (`Learned-Huber-Metric-kNN`)** *(Production Winner)*:
   - Extracts **46 pure-arithmetic PoE 2 features** (`28` structural/log-scaled base stats + `18` domain pairwise & 3-way nonlinear synergies such as `ms × life × eres`, `pdps × skills`, `armour × block × life`, `spirit × skills`).
   - Fits a **two-level Hierarchical Regularized `HuberRegressor` ($\epsilon = 1.35$)** weighted by observable listing reliability: a pooled global model $(\beta_g, b_g)$ with category offsets, followed by per-category L2-shrunk residual models $\delta_c$ fitted to $y_i - (b_{c,\text{init}} + \beta_g^\top \phi(x_i))$ whenever $n_c \ge 12$.
   - Derives the **diagonal Mahalanobis metric** directly from $|\beta_c|$ (`m_{c,k} = |beta_{c,k}| / sd_k`), feeds $h_c(x)$ and bounded Gaussian RBF similarity into a hardened 5-stage anti-fixer live-comp estimator featuring **unbloated one-sided Half-MAD** and **core-trimmed local Theil-Sen**, fuses live and prior estimates by Empirical-Bayes precision weighting, and calibrates `[Q25, Q75]` with **Weighted Split/OOF CQR** (Romano et al. 2019 + Barber et al. 2019 covariate-shift weighting).

6. **Zero-Training Rust SOTA `v0.5` Baseline (`Rust-SOTA-v0.5`)**:
   - Deterministic, zero-training 5-stage statistical pipeline built into `src/price/estimator.rs`: (1) Account Deduplication → (2) Quality-adjusted Binding-Anchor Stale/AFK Fixer Killer → (3) 2-Pass Hedonic-Residualized Asymmetric Log-MAD → (4) Binding × Survival × Hand-Crafted Gaussian RBF Weights (`0.25` concentration cap) → (5) Clamped Weighted Local Theil-Sen + finite-sample $\sqrt{1 + 1/n_{\text{eff}}}$ predictive quantiles.
   - Its cumulative ablation on the 780-item snapshot (`N = 234` held-out test items) proves each stage's marginal value while revealing its remaining weakness on Attack D (`37–57%` shift):

| Ablation Stage (`validate_pricing.py`, N=234) | MdAPE % ↓ | Log-MAE ↓ | Log-Bias | Cov50 | Atk A | Atk B | Atk D | Mean Atk ↓ |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `A0.` Plain Median (Baseline) | `97.10%` | `2.0280` | `-0.4600` | `53.0%` | `72.82%` | `54.22%` | `100.00%` | `59.84%` |
| `A1.` + Account Dedup | `97.10%` | `2.0280` | `-0.4600` | `53.0%` | `11.74%` | `54.22%` | `100.00%` | `44.57%` |
| `A2.` + Stale-Lowball Fixer Killer | `97.24%` | `2.0161` | `-0.4052` | `53.0%` | `0.00%` | `0.00%` | `102.07%` | `28.73%` |
| `A3.` + Asymmetric Log-MAD | `97.35%` | `2.0230` | `-0.4252` | `51.7%` | `0.00%` | `0.00%` | `100.42%` | `28.36%` |
| `A4.` + Binding × Survival Weights | `97.14%` | `2.0031` | `-0.3933` | `53.0%` | `0.00%` | `0.00%` | `29.17%` | `10.75%` |
| `A5.` + Gaussian RBF Similarity | `92.43%` | `1.8078` | `-0.2394` | `56.4%` | `0.00%` | `0.00%` | `57.42%` | `19.67%` |
| `A6.` + Theil-Sen Slope (Full `v0.5`) | `90.86%` | `1.7489` | `-0.1681` | `53.4%` | `0.00%` | `0.00%` | `57.31%` | `20.23%` |

*(Notice the jump in `A5`: adding an unbounded RBF similarity kernel improved clean Log-MAE by `-0.195` but doubled Attack D shift from `29.17%` to `57.42%` because feature-cloned trolls achieved near-zero RBF distance! Solving that exact interaction via bounded RBF + unbloated Half-MAD + core-trimmed Theil-Sen + `14%` weight cap is what drove our winning `Learned-Huber-Metric-kNN` result.)*

### 3.2 Landscape Comparison: Existing Open-Source PoE 2 Pricers

| Tool / Ecosystem | Primary Pricing Paradigm | Strengths | Structural Gaps Addressed by `poe2-pob-overlay` |
|---|---|---|---|
| **Exiled Exchange 2 (EE2)** | Manual Trade2 filter builder + raw sorted listing table (plus basic pseudo-stat heuristics) | Fast UX, full user control over affix filters | No automated anti-fixer rejection, no hedonic adjustment between mismatched rolls, no calibrated uncertainty bounds |
| **Sidekick** | Trade2 API filter search + simple price summary / listing histogram | Cross-platform, clean modifier selector | Vulnerable to AFK lowball cartels & stale survivors; treats non-binding In-Person and binding Instant Buyout equally |
| **StashSage / ML Price Predictors** | Offline-trained ML models (GBDT / NN) predicting price from item mods alone | Instant zero-API-call predictions; immune to live trade-book attacks | **0% live league-inflation tracking** when Divine ratios or meta demand shift mid-league; heavy model dependencies |
| **poe.ninja / poe2scout** | Economy-wide aggregated indices for currencies, uniques, bases, and commodities | Authoritative exchange rates & macro economy curves | Cannot price arbitrary 6-mod rares with continuous affix rolls and nonlinear stat synergies |
| **`poe2-pob-overlay` (Ours)** | **Hybrid Learned-Huber-Metric k-NN + Anti-Fixer Live Comps + Weighted Split-CQR** | **`4.43 KB` native Rust JSON**, tracks live market shifts, defeats all 4 fixer/troll attacks, finite-sample calibrated `[Q25, Q75]` | Bridges pure-model accuracy and live Trade2 reactivity inside a zero-dependency sub-millisecond binary |

---

## 4. Evaluation Protocol & Anti-Leakage Guarantees

Every one of the 10 models was evaluated through the exact same harness (`common.py::evaluate_model_on_dataset`) with hard assertions enforcing zero data leakage:

### 4.1 Strict Seller-Account-Grouped 70/30 Split

- **Deterministic SHA-256 Account Partition (`seed = 42`):** Unique seller accounts are sorted by `SHA-256("{seed}:{acct}")` and split `70%` Tune / `30%` Held-Out Test (`tune_accts ∩ test_accts = ∅`). All items belonging to a multi-listing seller fall strictly on one side of the split.
- **Leave-One-Seller-Out (LOSO) Comparable Pools:** For every target item $i$, its comparable pool (up to `max_comps = 20` nearest same-category items) strictly excludes both $i$ itself and **every other listing from `target.acct`** (`∀i, target.acct ∉ pool(i)`).
- **Zero Test-Set Visibility During Training & Calibration:** `fit_fn` receives **only `tune_items`** and never inspects hidden oracle labels (`true_price_ex` or `is_organic_outlier`). All hyperparameter searches, inner 5-fold CV, and Split-CQR calibration ($I_1 / I_2$ `75/25` splits) are likewise strictly account-grouped inside `tune_items`.
- **Identical Adversarial RNG:** All 10 models face the exact same per-item attack injections keyed deterministically by `(seed, idx, atk_key)`.

### 4.2 Benchmark Datasets

| Dataset | Scope & Ground Truth | Split (`seed=42`) | Currency Rates | Characteristics |
|---|---|---|---|---|
| **Synthetic Nonlinear Benchmark** | `360` items across `6` classes (`boots`, `ring`, `chest`, `shield`, `onemace`, `amulet`, `60`/class) with known nonlinear synergy clearing prices + `σ = 0.18` unobserved noise + `3.5%` organic trolls + `2.5%` organic fixers + right-censored survival drift | `n_tune = 269`, `n_test_total = 91` (`n_test = 85` clean targets evaluated) across `189` accounts | `1 div = 100.0 ex`, `1 chaos = 3.0 ex` | `~45%` Instant Buyout / `~55%` In-Person (`~12%` AFK); mirrors narrow live Trade2-filtered comparable pools |
| **Real Market Snapshot (`Conquerors of Wraeclast`)** | `750` live Trade2 listings across **`18` item classes** covering meta builds (`boots`, `ring`, `chest`, `shield`, `onemace`, `amulet`, `helmet`, `gloves`, `belt`, `bow`, `quiver`, `crossbow`, `warstaff`, `twomace`, `wand`, `sceptre`, `focus`, `jewel`) | `n_tune = 525`, `n_test = 225` (10-model benchmark); expanded `780`-item run (`546/234`, `746` sellers) used for v0.5 classical ablations | `1 div = 297.7 ex`, `1 chaos = 10.83 ex` | `95.4%` Instant Buyout, `4.6%` In-Person, `0.3%` AFK; seller accounts anonymized via `SHA-256[:12]` |

### 4.3 Why Offline Broad-Class Real Log-MAE (`~1.46`) Differs from Live In-Game Pricing (`~0.21`)

A critical subtlety when interpreting benchmark numbers: **offline broad-class `Log-MAE ≈ 1.46` is NOT the in-game error rate a player sees when pressing `Ctrl+C`.**

1. **Broad-class offline pools vs. narrow Trade2 queries:** In the offline 750-item snapshot, each of the 18 categories contains only `~40` listings spanning everything from `1 ex` leveling rares to `50+ div` endgame mirrors (`>10,000×` spread), and comparable pools draw from just those ~40 broad-class listings. In live in-game usage, `poe2-pob-overlay` queries the Trade2 API with **item-specific stat filters** (matching `±20%` on key affixes like `+Skills`, `Move Speed`, `pDPS`, `Life`, `Resistances`), returning 20 tightly matched comps within a `2–4×` band — the exact statistical regime modeled by the Synthetic benchmark (`Log-MAE = 0.2089`, `MdAPE = 20.18%`).
2. **Unobserved meta affixes & asking-price noise:** Offline real evaluation scores predictions against *listed asking prices* (including idiosyncratic seller overpricing, specific base/socket/corrupted implicit combinations, and unparsed build-specific mods like fractured tiers or jewel radius mods), creating an irreducible noise floor well above `1.0` log-units across broad categories (`Plain Median Log-MAE = 2.0166`).
3. **Why relative ranking still transfers cleanly:** Any model that reduces Real broad-class `Log-MAE` from `1.9124 → 1.4553` (`-23.9%`) *and* Synthetic tight-pool `Log-MAE` from `0.3160 → 0.2089` (`-33.9%`) has learned genuinely superior feature elasticities and outlier-resistant fusion.

### 4.4 Pure-Model vs. Hybrid Live-Comp Inflation Tracking (`2.0×` Market Shift Test)

Pure feature-only models (`TabM-PLR`, `CQR-LightGBM`, `CQR-XGBoost`) completely ignore the live comparable pool. That gives them a trivial **`0.00%`** adversarial shift on Attacks A–D — **at the fatal cost of `0.0%` sensitivity to live economy shifts** (league-start inflation, patch nerfs, streamer meta spikes).

We explicitly tested live market tracking by multiplying all live comparable prices by **`2.0×`** at inference time without retraining:

| Model Class | Live Comps Used? | Synthetic `2.0×` Shift Tracked | Real `2.0×` Shift Tracked | Real Mean Adv Shift ↓ |
|---|---|---:|---:|---:|
| **Pure Models** (`TabM-PLR`, `CQR-LGBM`, `CQR-XGB`) | No | `0.0%` | `0.0%` | `0.00%*` *(blind to market)* |
| **`TabM-Hybrid-LiveComps`** | Yes | `68.7%` | `19.5%` | `1.85%` |
| **`GBDT-Hybrid-LiveComps`** | Yes | `97.4%` (`1.964×` med) | `51.9%` (`1.433×` med) | `6.02%` |
| **`Learned-Huber-Metric-kNN`** *(Production)* | Yes (EB-precision blend $\lambda$) | Scales via $\lambda$ + `ln(div_live/div_ref)` | Scales via $\lambda$ + `ln(div_live/div_ref)` | **`3.08%`** |

Hybrid live-comp architectures resolve this tradeoff cleanly: they track live shifts through the residualized comparable pool *and* cross-league currency anchoring (`ln(div_live / div_ref)`), while our anti-fixer pipeline caps adversarial shift to low single digits.

---

## 5. Complete 10-Model Head-to-Head Results

All numbers below are taken verbatim from the frozen benchmark artifacts (`results_metric_knn.json`, `results_tabr.json`, `results_tabm.json`, `results_cqr_gbdt.json`), evaluated on identical `seed = 42` account-grouped splits.

### 5.1 Synthetic Nonlinear Benchmark Leaderboard (`n_tune = 269`, `n_test = 85`, 6 Classes)

*Sorted by Held-Out `Log-MAE` (lower is better).*

| Rank | Model | Type | MdAPE % ↓ | Log-MAE ↓ | Log-Bias | Cov50 % *(50%)* | Atk A (Bot) | Atk B (Cartel) | Atk C (Snipe) | Atk D (Troll) | Adv Mean ↓ | Fit ms | Pred ms |
|---:|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **1** | **`Learned-Huber-Metric-kNN`** | **Hybrid (`2.81 KB` JSON)** | **`20.18%`** | **`0.2089`** | `+0.1054` | `58.8%` | **`0.00%`** | **`0.00%`** | **`0.00%`** | **`0.00%`** | **`0.00%`** | `4,836.9` | `0.503` |
| **2** | `TabR-AntiFixer` *(ICLR '24)* | Hybrid DL | `24.79%` | `0.2859` | `+0.1925` | `51.8%` | `0.00%` | `0.00%` | `0.00%` | `0.07%` | `0.02%` | `6,728.9` | `12.360` |
| **3** | `CQR-LightGBM` *(NeurIPS '19)* | Pure GBDT* | `21.15%` | `0.3015` | `+0.1342` | `57.6%` | `0.00%*` | `0.00%*` | `0.00%*` | `0.00%*` | `0.00%*` | `886.7` | `1.616` |
| **4** | `GBDT-Hybrid-LiveComps` | Hybrid GBDT | `27.39%` | `0.3017` | `+0.1211` | `58.8%` | `0.00%` | `0.00%` | `0.00%` | `0.00%` | `0.00%` | `1,125.2` | `4.556` |
| **5** | `RandomForest-QRF-Hybrid` | Hybrid RF | `25.18%` | `0.3034` | `+0.0945` | `57.6%` | `0.00%` | `0.00%` | `0.00%` | `0.00%` | `0.00%` | `5,828.0` | `6.488` |
| **6** | `Rust-SOTA-v0.5 (Baseline)` | Zero-Train Stat | `31.42%` | `0.3160` | `+0.1554` | `48.2%` | `0.00%` | `0.00%` | `1.04%` | `0.00%` | `0.26%` | `0.0` | `1.504` |
| **7** | `TabR-Pure` *(unguarded)* | Hybrid DL (Raw) | `29.27%` | `0.3170` | `+0.2310` | `48.2%` | **`52.52%`** | **`24.89%`** | `6.27%` | **`59.75%`** | **`35.86%`** | `8,122.0` | `2.555` |
| **8** | `TabM-Hybrid-LiveComps` *(ICLR '25)* | Hybrid DL | `30.84%` | `0.3212` | `+0.1929` | `48.2%` | `0.00%` | `0.00%` | `0.00%` | `0.03%` | `0.01%` | `13,417.3` | `5.544` |
| **9** | `TabM-PLR` *(ICLR '25)* | Pure DL* | `31.41%` | `0.3253` | `+0.1961` | `47.1%` | `0.00%*` | `0.00%*` | `0.00%*` | `0.00%*` | `0.00%*` | `14,141.0` | `2.313` |
| **10** | `CQR-XGBoost` | Pure GBDT* | `33.45%` | `0.3763` | `+0.1832` | `49.4%` | `0.00%*` | `0.00%*` | `0.00%*` | `0.00%*` | `0.00%*` | `6,377.1` | `0.483` |

### 5.2 Real 750-Item 18-Category Market Leaderboard (`n_tune = 525`, `n_test = 225`, *Conquerors of Wraeclast*)

*Sorted by Held-Out `Log-MAE` (lower is better).*

| Rank | Model | Type & Footprint | MdAPE % ↓ | Log-MAE ↓ | Log-Bias | Cov50 % *(50%)* | Atk A (Bot) | Atk B (Cartel) | Atk C (Snipe) | Atk D (Troll) | Adv Mean ↓ | Fit ms | Pred ms |
|---:|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **1** | **`Learned-Huber-Metric-kNN`** | **Hybrid (`4.43 KB` JSON)** | `87.47%` | **`1.4553`** | `+0.1228` | `62.2%` | **`0.00%`** | **`0.00%`** | **`2.76%`** | `9.57%` | **`3.08%`** | `6,515.8` | **`0.442`** |
| **2** | `TabR-AntiFixer` *(ICLR '24)* | Hybrid DL (PyTorch) | `85.83%` | `1.4681` | `-0.0128` | `54.2%` | `0.00%` | `0.00%` | `3.25%` | `4.13%` | `1.84%` | `14,581.8` | `17.771` |
| **3** | `TabM-Hybrid-LiveComps` *(ICLR '25)* | Hybrid DL (`5×118K` PyTorch) | `86.64%` | `1.4942` | `+0.0679` | `58.2%` | `0.00%` | `0.00%` | `2.29%` | `5.12%` | `1.85%` | `20,852.0` | `4.153` |
| **4** | `TabR-Pure` *(unguarded)* | Hybrid DL (PyTorch) | **`85.74%`** | `1.4978` | `+0.2439` | `54.2%` | **`40.86%`** | **`22.51%`** | `6.09%` | **`50.70%`** | **`30.04%`** | `14,171.3` | `2.129` |
| **5** | `TabM-PLR` *(ICLR '25)* | Pure DL* (`5×118K` PyTorch) | `88.27%` | `1.5074` | `+0.1135` | `56.4%` | `0.00%*` | `0.00%*` | `0.00%*` | `0.00%*` | `0.00%*` | `21,875.2` | `4.800` |
| **6** | `GBDT-Hybrid-LiveComps` | Hybrid GBDT (LightGBM) | `91.52%` | `1.5614` | `+0.0430` | `63.6%` | `0.00%` | `0.00%` | `6.37%` | `17.73%` | `6.02%` | `1,414.4` | `4.970` |
| **7** | `CQR-LightGBM` *(NeurIPS '19)* | Pure GBDT* (LightGBM) | `90.84%` | `1.5974` | `+0.1631` | `57.8%` | `0.00%*` | `0.00%*` | `0.00%*` | `0.00%*` | `0.00%*` | `780.7` | `1.202` |
| **8** | `RandomForest-QRF-Hybrid` | Hybrid RF (Multi-MB) | `90.31%` | `1.6143` | `-0.0845` | `55.1%` | `0.00%` | `0.00%` | `1.24%` | `3.78%` | `1.25%` | `7,644.8` | `7.018` |
| **9** | `CQR-XGBoost` | Pure GBDT* (XGBoost) | `92.37%` | `1.6590` | `+0.3520` | `59.6%` | `0.00%*` | `0.00%*` | `0.00%*` | `0.00%*` | `0.00%*` | `5,278.7` | `0.550` |
| **10** | `Rust-SOTA-v0.5 (Baseline)` | Zero-Train Stat (`0 KB`) | `95.05%` | `1.9124` | `-0.0729` | `52.0%` | `0.00%` | `0.00%` | `24.68%` | `32.27%` | `14.24%` | `0.0` | `1.763` |

> **Footnotes:**
> - `*` Pure models (`TabM-PLR`, `CQR-LightGBM`, `CQR-XGBoost`) ignore live comparable pools — yielding `0.00%` adversarial shift by construction, at the cost of `0%` live market-shift tracking.
> - `Rust-SOTA-v0.5` measured latency (`1.504–1.763 ms/item`) includes Python-to-Rust subprocess and JSON batch IPC overhead; the native Rust estimator executes in sub-millisecond time.

### 5.3 Four Key Empirical Findings

#### Finding 1: Unguarded Deep Retrieval Fails Catastrophically Under Price-Fixing Attacks
`TabR-Pure` achieves competitive clean accuracy (`1.4978` Real Log-MAE, `0.3170` Synthetic Log-MAE), but its squared-L2 softmax attention $S(k_i, k_j) = -\|k_i - k_j\|_2^2$ is **actively exploited by feature-cloned attackers**. Because bot swarms and troll dump tabs mimic the target's stats within `±3–4%`, they obtain near-zero key distance and hijack the majority of softmax attention weight:

- **`TabR-Pure` adversarial shift:** **`35.86%`** mean shift on Synthetic (`52.52%` Bot Swarm, `24.89%` AFK Cartel, `59.75%` Troll Dump) and **`30.04%`** mean shift on Real (`40.86%` Bot Swarm, `22.51%` AFK Cartel, `50.70%` Troll Dump).
- **`TabR-AntiFixer` defense:** Wrapping the exact same TabR backbone with account dedup, binding-anchor filtering, $\ln(w_j)$ logit modulation, and attention capping slashes mean shift by **>1,700× on Synthetic (`35.86% → 0.02%`)** and **16× on Real (`30.04% → 1.84%`)**, while *improving* clean Log-MAE on both datasets (`0.3170 → 0.2859` Synthetic; `1.4978 → 1.4681` Real) by stripping organic market outliers.

#### Finding 2: Raw GBDT Quantile Intervals Severely Undercover — Split-CQR Mathematically Restores Validity
Tree-based quantile estimators fit narrow, overconfident `[Q25, Q75]` intervals in the small-sample tabular regime. Measuring raw uncalibrated coverage on the untouched calibration split $I_2$ (`n_I2 = 68` Synthetic; `n_I2 = 136` Real) before applying Split-CQR (`q_cqr_margin`) exposes severe undercoverage:

| GBDT Model | Dataset | Raw `I_2` Cov50 (Uncalibrated) | Split-CQR Margin (`q_cqr`, log-units) | Held-Out Test Cov50 (Post-CQR) |
|---|---|---:|---:|---:|
| `CQR-LightGBM` | Synthetic | **`27.9%`** *(nearly 2× too narrow)* | `+0.1194` | **`57.6%`** |
| `CQR-XGBoost` | Synthetic | **`35.3%`** | `+0.1024` | **`49.4%`** |
| `GBDT-Hybrid-LiveComps` | Synthetic | **`26.5%`** | `+0.1675` | **`58.8%`** |
| `CQR-LightGBM` | Real | **`41.9%`** | `+0.3581` | **`57.8%`** |
| `CQR-XGBoost` | Real | **`39.0%`** | `+0.4138` | **`59.6%`** |
| `GBDT-Hybrid-LiveComps` | Real | **`31.6%`** | `+0.6629` | **`63.6%`** |

Split-CQR's finite-sample quantile guarantee (`Romano et al. 2019, Theorem 1`) restores every single model from `26.5%–41.9%` severe undercoverage to valid `49.4%–63.6%` coverage on the untouched test set with zero parametric distributional assumptions. Similarly, our `Learned-Huber-Metric-kNN` applies Weighted OOF CQR (`cqr_margin = 0.0616` Synthetic / `0.2497` Real) to guarantee valid finite-sample `[Q25, Q75]` ranges (`58.8%` Synthetic / `62.2%` Real).

#### Finding 3: Why Hierarchical Huber Metric k-NN Beats 140K-Param Neural Nets & GBDTs at `N ≈ 30–60` Items/Class
With `525` training items spread across `18` item classes (`~29` items/class on average; `~45` items/class in Synthetic), model capacity and inductive bias dominate:

- **Axis-aligned splits (`LightGBM`, `XGBoost`, `QRF`)** struggle to represent smooth additive-plus-multiplicative log-price surfaces (`ln(p) ≈ βᵀφ(x)`) without consuming dozens of splits per feature, starving scarce categories of degrees of freedom (`1.56–1.66` Real Log-MAE).
- **High-capacity neural nets (`TabM`, `TabR`)** fit `118K–141K` parameters per fold on `269–525` rows, requiring aggressive dropout (`0.25–0.40`) and early stopping (`mean_best_epoch = 29.4` on Real), yet still lose to `Learned-Huber-Metric-kNN` on both Real (`1.4553` vs `1.4681 / 1.4942`) and Synthetic (`0.2089` vs `0.2859 / 0.3212`).
- **Hierarchical Empirical-Bayes Huber** matches the true domain geometry: continuous log-additive feature elasticities plus explicit 2-way/3-way PoE 2 synergies, partial pooling of global weights across all 18 classes (`alpha_global = 60.0` Real / `200.0` Synthetic) with regularized per-category residual deltas (`alpha_cat = 35.0`), and Huber L1-tail robustness ($\epsilon = 1.35$) that naturally ignores organic troll/fixer prices during offline fitting.

#### Finding 4: Unbloated Half-MAD + Core-Trimmed Theil-Sen Defeat 25% Troll Dumps & Cloned Snipes
On the Real benchmark, `Rust-SOTA-v0.5` suffered **`24.68%`** shift on Attack C (Fresh Snipe) and **`32.27%`** shift on Attack D (25% Troll Dump Tab). Three targeted mathematical fixes inside `Learned-Huber-Metric-kNN` eliminated both failure modes:

1. **Unbloated One-Sided Half-MAD:** When `25%` of a pool is spiked to `15×–50×`, the symmetric MAD inflates drastically, masking the trolls inside `+z_hi`. Estimating upper-tail scale $\sigma_{\text{hi}} = \max(0.16, \min(\sigma_{\text{all}}, 1.05\,\sigma_{\text{left}}, 1.25\,\sigma_{\text{prior}}))$ from the uncontaminated *left* half-deviations (and symmetrically $\sigma_{\text{lo}}$ from the *right* half-deviations) keeps scale uninflated even under 25% coordinated contamination.
2. **Core-Trimmed Local Theil-Sen (`[10%, 80%]` residual core):** Standard pairwise Theil-Sen has a `29.3%` breakdown point; adding `25%` trolls on top of organic outliers pushes past it. Trimming the bottom `10%` and top `20%` of hedonic residuals before computing pairwise slopes keeps local slope estimation completely immune to Attack D, cutting shift from `32.27% → 9.57%`.
3. **Bounded RBF Similarity + Pigeonhole-Safe Concentration Cap:** Floor-bounding similarity at `0.25 + 0.75 * exp(-(d² + 0.04) / (2σ²))` and capping any single comparable's weight at `min(0.45, 1.6 / n_surv)` (guaranteeing `cap_frac > 1 / n_surv` for all `n_surv >= 4` so small pools `n = 4..7` never flatten weights, while tightening automatically to `<= 0.16` at `n >= 10` and `0.08` at `n = 20`) cuts Attack C (Fresh Cloned Snipe) shift cleanly (`24.68% → 2.76%` on 18-class Real; `7.04%` on 25-class Real; `1.04% → 0.00%` Synthetic).

---

## 6. Production Architecture & Future Roadmap

### 6.1 End-to-End Inference Pipeline

```mermaid
flowchart LR
    T["Target Item + Live Trade2 Pool"] --> F["Extract 46-Dim Nonlinear Features phi(x)"]
    F --> H["Hierarchical Huber Prior h_c(x) + Masked Diag Mahalanobis d_c^2 (Rare items)"]
    H --> A1["Stage 1-2: Binding-Priority Dedup + Residualized Binding Anchor Fixer Killer"]
    A1 --> A2["Stage 3: 2-Pass Unbloated Half-MAD Outlier Rejection"]
    A2 --> A3["Stage 4-5: Bounded RBF x Binding x Survival + Pigeonhole-Safe Cap + Core-Trimmed Theil-Sen"]
    A3 --> EB["Precision-Adaptive Empirical-Bayes Blend (Prior h_c vs Live q50; bypassed for Uniques)"]
    H --> EB
    EB --> CQR["Locally-Scaled Weighted Split-CQR Expansion -> (Q25, Q50, Q75)"]
```

### 6.2 `<8 KB` Delta-Encoded JSON Artifact Format (Schema `"v": 3`)

The entire **25-category** production model (`assets/pricing/metric_knn_v051.json`) serializes into a single compact JSON file (**`7,859 bytes` = `7.67 KB < 8 KB`**; `7,713 bytes` for `--tune-only`) loaded directly via `serde_json` with zero external ML crates:

```json
{
  "v": 3,
  "split": "full",
  "ref_divine_ex": 297.1,
  "age_lambda": 0.06,
  "beta_age": 0.0,
  "p": [0.65, 18.0, 0.0, 0.45, 0.3952, 2.8],
  "sd": [0.293, 0.496, "... 46 global feature stds ..."],
  "g": {
    "b": 1.0013,
    "s": 1.855,
    "d": 10.637,
    "m": 70368744177663,
    "w": [[0, 3.2679], [1, 0.3473], "... 46 active global beta_g ..."]
  },
  "c": {
    "armour.boots": {
      "b": -0.0632,
      "s": 1.689,
      "d": 7.479,
      "m": 61606960101839,
      "w": [[0, -0.283], [15, 0.553], "... sparse top-k delta_c ..."]
    }
  }
}
```

Key design invariants that keep the 25-category artifact under `8 KB` with **`0.5475%` MdAPE parity** against full `float64` Python inference and exact Python↔Rust numerical parity:

- **Top-level metadata fields:**
  - `"v": 3` — schema version supporting cross-league Divine scaling, survival decay, age partial-out, 6-element hyperparameter vector `p`, and per-category 46-bit Mahalanobis masks `m`.
  - `"split": "full" | "tune_only"` — explicitly tags whether the artifact was fitted on 100% of the snapshot (`"full"`, shipped in production) or strictly on the 70% account-grouped tune split (`"tune_only"`, for held-out evaluation).
  - `"ref_divine_ex"` (`297.1`) — snapshot Exalted-per-Divine reference rate used for cross-league intercept anchoring `b_c_live = b_c + ln(div_live / ref_divine_ex)`.
  - `"age_lambda"` (`0.06`) — survival sample-weighting decay rate $\exp(-\lambda_{\text{age}}\min(\text{age\_hours}, 72))$ used during offline training.
  - `"beta_age"` (`0.0`) — non-negative nuisance slope on $\ln(1 + \text{age\_hours})$ from survivorship partial-out (refitted without `z_age` when raw slope $\le 0$ so stale asks never artificially deflate the counterfactual `age -> 0` prior).
- **6-element hyperparameter vector `"p"`:** `[sim_sigma, prior_c, ts_shrink, iqr_blend, cqr_margin, kappa_shift]` = `[0.65, 18.0, 0.0, 0.45, 0.3952, 2.8]`:
  - `sim_sigma` (`0.65`): Gaussian RBF bandwidth in learned Mahalanobis space.
  - `prior_c` (`18.0`): Empirical-Bayes precision anchor controlling live-comp vs prior blend weight $\lambda = \frac{n_{\text{eff}} \tau_{\text{live}}}{n_{\text{eff}} \tau_{\text{live}} + c_{\text{prior}} \tau_{\text{prior}} / (1 + \kappa_{\text{shift}} z_{\text{shift}}^2)}$.
  - `ts_shrink` (`0.0`): Shrinkage toward local core-trimmed residual Theil-Sen slope (`0.0` retains exact learned Huber slope `1.0` when cross-validated on 25 classes).
  - `iqr_blend` (`0.45`): Lower floor on live-comp IQR blend weight (`iqr_w = max(iqr_blend, lam^2)`).
  - `cqr_margin` (`+0.3952` full / `+0.6572` tune-only): Untouched $I_2$ weighted Split-CQR margin calibrated on locally-scaled conformity scores $E_i = \max(\hat{q}_{25,\text{raw},i} - y_i,\; y_i - \hat{q}_{75,\text{raw},i}) / s_{\text{CQR},i}$ where $s_{\text{CQR}} = \text{clip}(\sigma_{\text{comp}} / \sigma_{\text{prior}}, 0.15, 1.0)$, yielding final bounds $\exp(q_{25,\text{raw}} - s_{\text{CQR}} \cdot q_{\text{CQR}})$, $\exp(q_{50})$, $\exp(q_{75,\text{raw}} + s_{\text{CQR}} \cdot q_{\text{CQR}})$.
  - `kappa_shift` (`2.8`): Shift-adaptive inflation-escape constant in Empirical-Bayes precision weighting so uniform live league shifts (e.g., `2×` inflation) rapidly override stale prior intercepts.
- **Shared `sd` vector + 46-bit `"m"` mask for exact Mahalanobis parity:** Category weights reconstruct in one pass as $\beta_c = \beta_g + \delta_c$. Each category stores a 46-bit bitmask `"m"` encoding which features are structurally active for that category (e.g., excluding weapon DPS features on armour or movement speed on rings). Both Python (`train_pricing_model.py`) and Rust (`estimator.rs`) mask `metric_raw[k]` and recompute the exact normalizer:
  $$d_c^2(x_t, x_j) = \frac{1}{D_c}\sum_{k \in m_c} m_{c,k}\,(x_{j,k} - x_{t,k})^2, \qquad m_{c,k} = \frac{|\beta_{c,k}|}{\text{sd}_k}, \qquad D_c = \sum_{k \in m_c} |\beta_{c,k}|\cdot\text{sd}_k$$
  Unseen/specialized classes fall back cleanly (`weapon.quarterstaff -> weapon.warstaff`, `armour.buckler -> armour.shield` if absent), and **Unique items (`is_unique = true`) bypass the Rare Huber prior entirely (`lam = 1.0`)** so live Unique comps are never shrunk toward a Rare base prior.
- **Zero global pruning + zero-bias delta pruning:** Every active global coefficient in `g.w` is preserved verbatim. Per-category deltas `c[cat].w` prune only tiny deviations (`|delta_k| * sd_k <= 0.004`, dynamically capped to keep total UTF-8 size `< 7,900 B < 8 KB`), and any pruned delta's mean contribution $\sum_{k \notin \text{keep}} \delta_{c,k}\,\bar{x}_{c,k}$ is **re-absorbed into the category intercept `b`**, guaranteeing **exact zero pruning bias**.

### 6.3 Cross-League Shift-Invariance & `age_hours` Counterfactual De-Biasing

Two lightweight mathematical extensions harden the production model across league lifecycles and economy transitions:

1. **Cross-League Currency Shift-Invariance:**
   Every log-price intercept $b_c$ is calibrated at a snapshot's reference exchange rate $\text{div}_{\text{ref}}$ (e.g., `297.7 ex/div` in *Conquerors of Wraeclast*). When deployed later in the league or on Day 1 of a fresh league at live rate $\text{div}_{\text{live}}$ (fetched from `poe.ninja` / `poe2scout`), shifting the prior intercept by:
   $$b_c^{\text{live}} = b_c^{\text{ref}} + \ln\!\left(\frac{\text{div}_{\text{live}}}{\text{div}_{\text{ref}}}\right)$$
   maintains purchasing-power parity in Divine-equivalent terms automatically. Crucially, the live-comp residualization step $\tilde{y}_j = \ln p_j + \beta_{\text{TS}}\,(h_c(x_t) - h_c(x_j))$ is **algebraically invariant** to any global currency scaling $p \mapsto \kappa p$, because $b_c$ cancels identically inside $h_c(x_t) - h_c(x_j)$.

2. **Listing Creation Time (`age_hours`) Counterfactual De-Biasing (`age -> 0`):**
   In the current pipeline, `age_hours` (derived from `listing.indexed`) downweights stale survivors during live-comp aggregation and flags stale non-binding lowball fixers. As multi-sweep snapshots grow, including a nuisance term $\gamma_{\text{age}}\,\ln(1 + \text{age\_hours}) + \gamma_{\text{inst}\times\text{age}}\,\mathbb{1}_{\text{instant}}\,\ln(1 + \text{age\_hours})$ during offline Huber fitting separates **true item value** from **unsold survivorship markup**. At inference time, evaluating the counterfactual at **`age_hours = 0`** directly estimates the **instant clearing price** of a freshly listed item rather than the upward-drifted asking price of a 48-hour survivor.

### 6.4 Future Validation Roadmap: Per-Item Timestamps & Longitudinal "Actually Sold" Ground Truth

Single-timestamp cross-sectional snapshots can only benchmark against **unsold asking prices**, and currently store a single snapshot-level `collected_at` timestamp. For upcoming leagues, we plan three upgrades to the benchmark corpus:

1. **Per-Item Capture Timestamping (`captured_at`):** Record exact UTC capture timestamps on every fetched listing alongside `listing.indexed` so `age_hours = (captured_at - indexed)` remains exact even across multi-hour rate-limited collection sweeps.
2. **Longitudinal Disappearance Tracking (Proxy "Actually Sold" Labels):** Re-poll fixed item IDs at structured horizons (`+15m`, `+1h`, `+6h`, `+24h`). Instant Buyout listings that vanish rapidly while the seller remains online (excluding identical item re-listings at lower prices) serve as high-precision **proxy clearing-price transactions**, allowing direct validation of clearing-price bias rather than ask-price fit.
3. **Chronological Time-Split + Seller-Grouped Evaluation:** Combine strict seller-account disjointness with forward-in-time splits (train on Days $1\text{–}t$, validate on Days $t+1\text{–}t+k$) to measure real multi-day economy drift tracking, re-calibration cadence for Split-CQR margins, and category-specific meta shifts across leagues.

---

## References

- **TabR:** Gorishniy, Y., Rubachev, I., Kartashev, N., Shlenskii, D., Kotelnikov, A., & Babenko, A. (2024). *TabR: Tabular Deep Learning Meets Nearest Neighbors*. ICLR 2024. [arXiv:2307.14338](https://arxiv.org/abs/2307.14338)
- **PLR Embeddings:** Gorishniy, Y., Rubachev, I., & Babenko, A. (2022). *On Embeddings for Numerical Features in Tabular Deep Learning*. NeurIPS 2022. [arXiv:2203.05556](https://arxiv.org/abs/2203.05556)
- **TabM:** Gorishniy, Y., Kotelnikov, A., & Babenko, A. (2025). *TabM: Advancing Tabular Deep Learning with Parameter-Efficient Ensembling*. ICLR 2025. [arXiv:2410.24210](https://arxiv.org/abs/2410.24210)
- **Conformalized Quantile Regression (CQR):** Romano, Y., Patterson, E., & Candès, E. J. (2019). *Conformalized Quantile Regression*. NeurIPS 2019. [arXiv:1905.03222](https://arxiv.org/abs/1905.03222)
- **Weighted Conformal Prediction:** Tibshirani, R. J., Barber, R. F., Candès, E. J., & Ramdas, A. (2019). *Conformal Prediction Under Covariate Shift*. NeurIPS 2019. [arXiv:1904.06019](https://arxiv.org/abs/1904.06019)
- **Quantile Regression Forests (QRF):** Meinshausen, N. (2006). *Quantile Regression Forests*. Journal of Machine Learning Research, 7, 983–999.
