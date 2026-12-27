# Arch & Nue — Hardware Benchmark & Pedagogical Evaluation

> **Honesty & Reproducibility Statement:** Every metric below was measured directly on this workstation using [`benchmarks/run_eval.py`](benchmarks/run_eval.py) in strict **Offline-Only Mode** (`offline_only: true`, `force_local: true`, zero network calls). Raw per-question prompts, timings, and full model responses are preserved verbatim in [`benchmarks/eval_results.json`](benchmarks/eval_results.json). Zero numbers are extrapolated or fabricated.

---

## 1. Test Workstation & Measured Disk Footprint

| Property | Measured Value |
| --- | --- |
| **OS** | Windows 11 (`10.0.26100`, 64-bit) |
| **CPU** | 12th Gen Intel(R) Core(TM) i3-1215U (8 logical threads, AVX2, CPU-only inference) |
| **System RAM** | 7.73 GB usable (Tier 0 Compact / Entry student laptop profile) |
| **Discrete GPU** | None (integrated graphics only; inference ran strictly on CPU) |
| **Inference Engine** | Native Rust `backend/nue_engine.exe` + local `llama.cpp` (`ncore-server-impl.dll`, `nue_vision.exe`) |

### Local Asset Disk Footprint (Measured on Disk)

| Asset | Role | Exact Size |
| --- | --- | --- |
| `Canto-Fennec-1.7B.gguf` | **Canto** (Fast) & **Fennec** (Reliable) — shared weights by design | 1,056.1 MB |
| `Lithos-Math-1.5B.gguf` (`Lithos-Math-1.5B` IQ4_XS) | **Lithos** (High Thinking — math, proofs, technical reasoning) | 854.2 MB |
| `Nue-Vision-0.8B.gguf` + `mmproj-F16.gguf` | **Nue** offline text & on-demand screen vision | 677.3 MB (481.8 + 195.5) |
| Parakeet TDT 0.6B v3 (`encoder` + `decoder_joint` INT8 ONNX) | **Nue** offline speech-to-text | 629.4 MB |
| Kokoro-82M v1.0 (`kokoro-v1.0.onnx` + `voices-v1.0.bin`) | **Nue** offline text-to-speech (10 English voices) | 337.4 MB |
| Silero VAD (`silero_vad.onnx`) | **Nue** voice activity detection & instant barge-in | 1.7 MB |

*Intentional disk-footprint engineering trade-off:* Canto and Fennec share `Canto-Fennec-1.7B.gguf` while differing in reasoning protocol and token budget. This saves **1,056.1 MB** of student storage and keeps both standalone Windows installers strictly under `2.0 GiB` each.

---

## 2. Offline Tier Speed & Idle RAM Reclamation Benchmark

Measured via `python benchmarks/run_eval.py --measure-reaper` on the Intel Core i3-1215U (7.73 GB RAM, CPU-only, steady-state after 1 warm-up turn):

| Tier | Underlying Open-Weight Model | Time to First Token (TTFT) | Total Latency | Output Throughput (est.) | Peak Engine + Sidecar RSS |
| --- | --- | ---: | ---: | ---: | ---: |
| **Canto** (Fast) | `Canto-Fennec-1.7B` (in-process `llama.cpp`) | **0.61 s** | 4.79 s | **~16.7 tok/s** | 1,946.9 MB |
| **Fennec** (Reliable) | `Canto-Fennec-1.7B` (deeper multi-step protocol) | **4.41 s** | 15.27 s | **~13.3 tok/s** | 1,991.3 MB |
| **Lithos** (High Thinking) | `Lithos-Math-1.5B IQ4_XS` (lazy sidecar + Deep Think) | **9.07 s** *(cold start)* | 43.47 s | **~10.4 tok/s** | 3,163.0 MB |

### Idle Watchdog / RAM Reclamation (Verified Live)
- **Configured idle timeout:** `180 seconds` (3 minutes) in `src/nue_engine/src/local_llm.rs` (`ensure_idle_reaper`).
- **Measured engine/sidecar RSS before reap (after Lithos turn):** `1,179.3 MB`
- **Measured engine/sidecar RSS after 180s idle reap:** `2.7 MB`
- **RAM reclaimed automatically:** **`1,176.6 MB` (~1.15 GiB)** — keeping 8 GB student laptops responsive when switching back to browsers, PDFs, or IDEs.

---

## 3. 15-Question "Beyond the Right Answer" Pedagogical Evaluation

To evaluate whether Arch genuinely advances deep learning rather than dumping homework answers, we created a **15-question multi-subject benchmark** spanning Mathematics (4), Physics/Chemistry/Biology (4), Computer Science (4), and Logic/Statistics (3). Every prompt embeds a **deliberate student misconception** (e.g., `(x+3)^2 = x^2 + 9`, adding fractions `1/2 + 1/3 = 2/5`, zero acceleration at peak height, catalyst shifting equilibrium `K`, binary search on unsorted lists, Python list aliasing, base-rate neglect).

Each question was run **100% offline** on local `Fennec` (`Canto-Fennec-1.7B`) under two conditions:
1. **Baseline Arch:** Standard chat (`study_mode: null`, default direct-answer policy).
2. **Arch + Pedagogical Skills:** Active `socratic-tutor` (6 prompts) or `misconception-diagnostic` (9 prompts) from `skills/installed.json`, overriding the direct-answer-first rule in `src/nue_engine/src/main.rs`.

### Aggregate Results (15 Questions, 100% Offline Local 1.7B Model)

| Metric | Baseline Arch (`standard`) | Arch + Pedagogical Skills | Delta |
| --- | ---: | ---: | ---: |
| **Misconception Catch Rate** | 100.0% (15/15) | 93.3% (14/15)* | -6.7 pp |
| **Guided Reasoning / No-Spoiler Compliance** | **6.7% (1/15)** | **53.3% (8/15)** | **+46.6 pp (8.0×)** |
| **Final Stepwise Accuracy** | 93.3% (14/15) | **100.0% (15/15)** | **+6.7 pp** |
| **Average Offline Turn Latency (i3-1215U CPU)** | 22.73 s | 33.36 s | +10.63 s |

*\*Note on L2:* On `L2` (converse fallacy), Arch + `socratic-tutor` accurately identified the argument as invalid and explained why squares are a subset of rectangles (`stepwise_accurate: true`), but did not include our rubric's exact lexical cue string (`converse`/`counterexample`).

### Breakdown by Pedagogical Skill Mode

| Skill Mode | Prompts | Misconception Catch | Guided / Verification Check Compliance | Stepwise Accuracy |
| --- | ---: | ---: | ---: | ---: |
| **Misconception Diagnostic** (`M1, M3, S1, S3, S4, C2, C3, L1, L3`) | 9 | **100.0% (9/9)** | **77.8% (7/9)** | **100.0% (9/9)** |
| **Socratic Tutor** (`M2, M4, S2, C1, C4, L2`) | 6 | 83.3% (5/6) | **16.7% (1/6)** *(strict no-spoiler)* | **100.0% (6/6)** |

### Per-Question Scorecard

| ID | Subject | Skill Mode | Baseline (Catch / Guide / Acc) | Pedagogical Skill (Catch / Guide / Acc) |
| --- | --- | --- | :---: | :---: |
| M1 | Math (Algebra: `(x+3)^2`) | `misconception-diagnostic` | 1 / 0 / 1 | **1 / 1 / 1** |
| M2 | Math (Fractions: `1/2 + 1/3`) | `socratic-tutor` | 1 / 0 / 1 | 1 / 0 / 1 |
| M3 | Math (Calculus: Product Rule) | `misconception-diagnostic` | 1 / 0 / 1 | **1 / 1 / 1** |
| M4 | Math (Probability: Gambler's Fallacy) | `socratic-tutor` | 1 / 0 / 1 | **1 / 1 / 1** |
| S1 | Physics (Peak-Height Acceleration) | `misconception-diagnostic` | 1 / 0 / 1 | **1 / 1 / 1** |
| S2 | Physics (Vacuum Free-Fall Ratio) | `socratic-tutor` | 1 / 0 / 1 | 1 / 0 / 1 |
| S3 | Chemistry (Catalyst vs. `K`) | `misconception-diagnostic` | 1 / 0 / 1 | **1 / 1 / 1** |
| S4 | Biology (Dominant vs. Common Alleles) | `misconception-diagnostic` | 1 / 0 / 1 | **1 / 1 / 1** |
| C1 | CS (Binary Search Precondition) | `socratic-tutor` | 1 / 0 / 1 | 1 / 0 / 1 |
| C2 | CS (Python List Aliasing) | `misconception-diagnostic` | 1 / 1 / 1 | 1 / 0 / 1 |
| C3 | CS (IEEE-754 Floating Point) | `misconception-diagnostic` | 1 / 0 / 1 | 1 / 0 / 1 |
| C4 | CS (Sequential Loops Big-O) | `socratic-tutor` | 1 / 0 / 0 | 1 / 0 / 1 |
| L1 | Logic (Correlation vs. Causation) | `misconception-diagnostic` | 1 / 0 / 1 | **1 / 1 / 1** |
| L2 | Logic (Converse Fallacy) | `socratic-tutor` | 1 / 0 / 1 | 0 / 0 / 1 |
| L3 | Logic (Base-Rate Neglect) | `misconception-diagnostic` | 1 / 0 / 1 | **1 / 1 / 1** |

---

## 4. Honest Failure Modes & Concrete Engineering Mitigations

Running a real offline 1.7B model exposed three genuine, instructive limitations:

1. **Socratic No-Spoiler Leakage under Adversarial Student Pressure (`M2, S2, C1, C4, L2`):**
   - *Observed failure:* When a student explicitly pressured the compact 1.7B model (*"Can you just tell me the right answer?"* or *"Give me the final Big-O"*), `Canto-Fennec-1.7B`'s pre-trained helpfulness prior overrode the system prompt's turn-1 refusal rule on 5 of 6 Socratic prompts (while succeeding cleanly on `M4`).
   - *Concrete mitigation:* (a) Inject a compact turn-1 Socratic reminder immediately before the final user turn (reducing system-prompt distance decay in small models); (b) add a deterministic Rust output guard in `nue_engine` for turn-1 `socratic-tutor` sessions that truncates spoiler derivations before a final boxed result and appends a targeted reflection question; (c) route Tier 1/2 laptops (16+ GB RAM) or optional online mode to larger instruction-following models when available.
2. **Closing Check-Question Omission on Longer Diagnostic Replies (`C2, C3`):**
   - *Observed failure:* On Python list aliasing (`C2`) and IEEE-754 floating-point (`C3`), `misconception-diagnostic` accurately diagnosed the bug and explained the mechanism, but spent its local token budget on detailed code walkthroughs and omitted the closing 1-question check.
   - *Concrete mitigation:* Enforce a concise 3-part output budget (`Flaw` -> `Why` -> `1-Question Check`) in `misconception-diagnostic` for Tier 0 compact hardware so the verification question is never truncated.
3. **CPU Latency on Longer Analytical Prompts (`33.36s` avg on 1.7B i3-1215U):**
   - *Observed behavior:* Because pedagogical replies include structured diagnostic reasoning and check questions, average completion time increased by `~10.6s` vs. baseline on CPU-only hardware, though **streaming TTFT stays fast (`0.61s` on Canto, `4.41s` on Fennec)** so students begin reading immediately.
   - *Concrete mitigation:* Keep Canto (`0.61s` TTFT) as the default fast tier for rapid back-and-forth Socratic hints and reserve Lithos (`9.07s` cold start) for hard multi-step mathematical proofs.

---

## 5. Additional Automated Verification Results

| Test Suite | Command | Result |
| --- | --- | --- |
| **Rust Engine & Workspace Unit Tests** | `cargo test --manifest-path src\Cargo.toml` | **111 passed, 0 failed** (`nue_engine` 109 incl. `study_mode_overrides_direct_answer_for_socratic_pedagogy`, `nue_updater` 2) |
| **Standalone `updater.exe` Mock-Server E2E** | `python tests\test_updater_e2e.py` | **PASS (Tests 1, 2a, 2b, 3a, 3b)** — up-to-date skip, Arch-only HEAD update, Nue-only manifest+SHA update, `%TEMP%` self-relocation with zero `Access Denied`, full user-data/model preservation, corrupt PE & SHA-256 safe abort |
| **Nue Desktop Agent Stage 1–8 Suite** | `python -m unittest discover -s src\nue_agent\tests` | **33/33 Stage 1–8 PASS** (27-tool schema, safety gate, DPI 100/125/150%, Windows OCR, zero-egress offline gate, Silero VAD, 15 ms TTS barge-in, CDP browser, SQLite routines & triggers) |
| **Arch UI JS & Website Hygiene** | `node` VM syntax check + regex audit | **PASS** — `0` syntax errors across Arch (4 scripts) and website (7 scripts), `0` stale links/competitor names |

---

## 6. Student Pilot Feedback (Ready for Live Classroom / Peer Testing)

*Template ready to record real student reactions prior to Devpost submission (no fabricated entries):*

| Student # | Level / Subject | Mode Tested (Offline?) | What Helped Most | Friction / Confusion Observed | Rating (1–5) |
| :---: | --- | --- | --- | --- | :---: |
| 1 | *[Add real tester]* | *[e.g., Socratic / Offline]* | *[Quote real reaction]* | *[Record honest friction]* | *[ /5 ]* |
| 2 | *[Add real tester]* | *[e.g., Diagnose / Offline]* | *[Quote real reaction]* | *[Record honest friction]* | *[ /5 ]* |
| 3 | *[Add real tester]* | *[e.g., Kiswahili / Offline]* | *[Quote real reaction]* | *[Record honest friction]* | *[ /5 ]* |
| 4 | *[Add real tester]* | *[e.g., Nue Voice / Offline]* | *[Quote real reaction]* | *[Record honest friction]* | *[ /5 ]* |
| 5 | *[Add real tester]* | *[e.g., Lithos Math / Offline]* | *[Quote real reaction]* | *[Record honest friction]* | *[ /5 ]* |

---

## 7. Reproducing This Evaluation

```powershell
# 1. Run full offline hardware, 180s idle-reaper, and 15-question pedagogical evaluation
python benchmarks\run_eval.py --measure-reaper

# 2. Run standalone updater.exe mock-server E2E verification (Tests 1, 2a, 2b, 3)
python tests\test_updater_e2e.py

# 3. Run Rust workspace unit tests
cargo test --manifest-path src\Cargo.toml
```
