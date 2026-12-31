# Tachyon Suite — Bluesky Launch Thread Draft (Human-Approved)

> **Publishing Policy:** Strictly human-reviewed and manually posted by `takyone` (zero automated posting bots).
> Each post is kept concise for Bluesky's 300-grapheme limit, with a warm, humble tone and respect for existing mature macOS utilities.

---

## Pre-Post Checklist (Manual)
- [ ] Verify release tag (`v0.1.0`) is live on `github.com/takyone/tachyon-suite` with Apple-notarized zips and `SHA256SUMS.txt`.
- [ ] Confirm `brew tap takyone/tap && brew install --cask tachyon-hub tachyon-notch tachyon-bar tachyon-mixer` installs cleanly on a fresh run.
- [ ] Record a crisp 10–15s MP4/GIF clip for Post 1 (Launcher `⌘Space` -> Notch Now Playing + Mixer slider) and a clean terminal/CI screenshot for Post 3.
- [ ] Publish Zenn Article #1 and drop the real URL into Post 4.

---

## 4-Post Launch Thread (Japanese)

### Post 1/4 — Intro + 10–15s Demo Clip
> 日々の macOS 作業を心地よく整えるために、Rust + AppKit で個人用ツール 4 本（Tachyon Suite）を 100% バイブコーディングで作ってみました。
> 素晴らしい既存アプリへの敬意を持ちつつ、自分好みの小さな常駐ツール群として Apple 公証＆Homebrew Tap で公開しています。
>
> *(Attach 10–15s MP4/GIF: TachyonHub ⌘Space -> TachyonNotch + TachyonMixer)*

### Post 2/4 — 1-Command Install + 4 Apps
> Homebrew から入れられます（Apple Silicon・4 本合計で外部クレート 23 個）：
>
> `brew tap takyone/tap`
> `brew install --cask tachyon-hub tachyon-notch tachyon-bar tachyon-mixer`
>
> ・Hub (`tyhub` ランチャー/MCP ハブ)
> ・Notch (再生/Keep Awake/棚)
> ・Mixer (アプリ別音量)
> ・Bar (メニューバー・macOS 26 Tahoe)

### Post 3/4 — Agent-First Hub & Shift-Left Verification
> TachyonHub は人 (`⌘Space`) と AI エージェント (`tyhub` / MCP Polyfill) が同じローカル資源を共有できる作りにしています。
> また手元の確認用として sTLA+ (7 仕様)・Verus (純粋 Rust ポリシー)・バイナリリンク検査をローカルフックと CI で回しています。
>
> *(Attach clean screenshot of `stla tlc` + `cargo verus verify` + `verify_no_telemetry.sh` passing)*

### Post 4/4 — Links
> リポジトリと開発メモはこちらにまとめました。気になったところやフィードバックがあれば気軽に Issue などいただけると嬉しいです！
>
> GitHub: https://github.com/takyone/tachyon-suite
> Zenn: <ZENN_ARTICLE_1_URL>

---

## 4-Post Paired English Thread (Optional / Separate Thread)

### Post 1/4 — Intro + 10–15s Demo Clip
> Built 4 small Rust/AppKit macOS utilities (Tachyon Suite) for my own daily workflow via 100% vibe coding.
> With full respect for the mature existing macOS apps in each category, they're now Apple-notarized and available via Homebrew Tap.
>
> *(Attach 10–15s MP4/GIF)*

### Post 2/4 — Install + 4 Apps
> Install on Apple Silicon (23 external crates across all 4 apps total):
>
> `brew tap takyone/tap`
> `brew install --cask tachyon-hub tachyon-notch tachyon-bar tachyon-mixer`
>
> • TachyonHub (`tyhub` launcher & MCP hub)
> • TachyonNotch
> • TachyonMixer (Process Tap)
> • TachyonBar (macOS 26 Tahoe)

### Post 3/4 — Agent-First Hub & Verification Peek
> TachyonHub shares local Services / Context / System across humans (`⌘Space` BM25F+RRF) and AI agents (`tyhub` CLI & MCP 2024–2026 Polyfill).
> Alongside tests, local Git hooks & CI run 7 sTLA+ specs, Verus proofs on `tachyon-policy`, and Mach-O linkage checks.
>
> *(Attach clean CI / verification screenshot)*

### Post 4/4 — Links
> Source code, verification plan, and bilingual (EN/JA) docs live here — casual issues and ideas are always welcome:
>
> https://github.com/takyone/tachyon-suite

---

## Ongoing Release Workflow (Human-in-the-Loop)
For future tagged releases (`vX.Y.Z`), generate a fresh editable draft from git history:

```bash
./scripts/generate-release-draft.sh --version v0.2.0
```

Edit the generated file in `docs/release-drafts/`, record a short clip when UI changes, and post manually.
