# Tachyon Suite — Zenn Article Outlines & Intro Drafts

> Human-authored / human-approved publishing plan.
> Tone: warm, calm, technical, humble — genuinely respectful of existing mature macOS apps, transparent about 100% vibe coding, zero hype.

---

## Article 1 (Launch Post): Vibe Coding + Shift-Left Formal Verification

### Title
**100% バイブコーディングで個人用 macOS 常駐ツール 4 本を作り、sTLA+ と Verus で安全境界を確かめてみた**

### Target Tags
`Rust` `macOS` `AppKit` `TLA+` `Verus`

### Intro Draft
日々の macOS 作業を自分好みに心地よく整えたくて、ランチャー・ノッチ操作・メニューバー整理・アプリ別音量ミキサーの 4 本の常駐ツール（**Tachyon Suite**）を、Rust とネイティブ AppKit（`objc2`）で作りました。

コードは 100% バイブコーディング（AI との対話・実装）で書いています。このジャンルには長年愛されている素晴らしい既存アプリや OSS がたくさんあり、それらへの敬意を持ちつつ、自分の日々の使い方に合わせて小さく組んだ個人用ツール群です。

4 本すべてをひとつの Cargo ワークスペースに統合しても、外部クレートは合計 23 個に収まり、待機時の負荷もごく小さく保てました。一方で、AI にコードを任せる量が増えるほど「権限プロンプトが意図せず出ないか」「ローカル限定の境界が崩れていないか」「非同期タスクや ACL のエッジケースで変な遷移が起きないか」を人間が目視だけで追い続けるのは大変です。

そこで本記事では、網羅的な組み合わせユニットテストを際限なく増やす代わりに、**sTLA+（Java 不要のモデルチェッカー）**、**PDD Kit / Verus（純粋な Rust ポリシー関数への数学的証明）**、そして **`otool -L` / `nm -u` による Mach-O バイナリ検査**をローカル Git フックへ Shift-Left した実践メモを共有します。

### Outline
1. **なぜ 4 本の小さな常駐ツールを個人用に作ったのか**
   - `TachyonHub`（ランチャー＆MCP ハブ）、`TachyonNotch`、`TachyonBar`、`TachyonMixer` の役割分担
   - 既存アプリへのリスペクトと、100% バイブコーディングで作る楽しさ・心地よさ
   - 4 アプリ統合で外部クレート 23 個・共通クレート 4 本（`policy` / `core` / `i18n` / `ui`）に収めた構成
2. **Shift-Left 形式検証の 4 レイヤー設計**
   - レイヤー 1：`sTLA+`（`vjeux/stlaplus`）で 7 本の状態遷移仕様を数秒で全探索（Java 不要で `pre-push` や Linux CI に載せやすい）
   - レイヤー 2：`crates/tachyon-policy` を `#![forbid(unsafe_code)]`・依存ゼロに分離し、`#[cfg(verus_only)]` で Verus 証明を同梱（通常ビルドはゼロオーバーヘッド）
   - レイヤー 3：ユニットテストを「文字列パース・境界値」に絞って `pre-commit` を数秒以内に保つ
   - レイヤー 4：`scripts/verify_no_telemetry.sh` で `Cargo.lock`・`TcpStream`・`curl`・Mach-O リンクシンボルを自動監査
3. **実際に Verus と sTLA+ に任せて助かったアプリロジックの例**
   - IAM Deny 優先＆フェイルクローズ、Polyfill タスク終端不変性、Notch の画面オフ／低バッテリー安全条件、ウィンドウ整列の画面収まり計算
4. **ローカル Git フックと Homebrew Tap での配布**
   - `.githooks/pre-commit` / `pre-push` の運用感と `brew tap takyone/tap` でのインストール導線

---

## Article 2 (Deep-Dive #1): Agent-First App Launcher & MCP 2024–2026 Polyfill Gateway

### Title
**人と AI が同じローカル資源を共有するエージェントファーストの macOS ランチャー＆MCP 2024–2026 Polyfill ゲートウェイを Rust で作った記録**

### Target Tags
`Rust` `MCP` `macOS` `AIAgent` `Security`

### Intro Draft
最近はローカルの AI エージェント（Claude Code、Codex、Antigravity など）と並行して作業する時間が増えました。すると「人が `⌘Space` で探したい情報（開いているタブ、ローカル開発サーバー、直前のスクショ、ディスク容量）」と「AI エージェントに文脈として渡したいローカル資源」が、ほとんど同じであることに気づきます。

そこで個人用ランチャーの **TachyonHub** を、ローカルマシンの資源（`Services` / `Context` / `System`）と MCP サーバー管理を外出しする **エージェントファーストの共有ハブ** として設計しました。人は `⌘Space` から日英統合の BM25F + RRF 検索を使い、AI エージェントは `tyhub` CLI や `hub_search` MCP ツール経由で同じ層へアクセスします。

この記事では、外部の HTTP クライアントクレートを一切入れずに Rust 標準ライブラリだけで組んだ、ローカル MCP Polyfill ゲートウェイ（`2024-11-05`〜`2026-07-28` 仕様の橋渡し）・Non-MCP Virtual Services・IAM ACL の実装メモをまとめます。

### Outline
1. **ランチャーを「人と AI の共有リソース層」に再定義する**
   - `Services`（ローカル MCP・開発ジョブ）、`Context`（タブ・ウィンドウ・クリップボード・Shots・外部プロバイダー）、`System`（ディスク診断・プロセス・設定）の 3 ドメイン統合
   - 複数チャネル（Okapi BM25F・CJK/ASCII N-gram・階層グループ一致・ファジー一致・任意のローカル埋め込み）を Reciprocal Rank Fusion（`k = 60`）で統合する検索設計
2. **MCP 2024–2026 Polyfill の設計メモ**
   - 古い MCP サーバー（`2024-11-05` 等）を最新仕様（`2026-07-28`）のクライアントから扱うためのネゴシエーションと構造化出力リフト
   - 有界な非同期 `PolyfillTaskStore`（終端状態の不可逆性・同時実行数と保持上限・TTL クランプを `sTLA+` と Verus で検証）
   - Non-MCP なローカル HTTP サービスを安全に仮想ツール化する `VirtualHttpToolSpec`
3. **HTTP クライアントクレートなしのローカル安全境界**
   - `0600` Unix ドメインソケット＋`getpeereid()` による同一 UID 検証
   - `validate_loopback_endpoint` / `validate_loopback_http_request` と `std::net::TcpStream` の組み合わせ
   - エージェント別 IAM ACL（明示 Deny 優先・フェイルクローズ）、Keychain からの秘密値注入、出力時の最長一致マスク（`[REDACTED]`）

---

## Article 3 (Deep-Dive #2): Native macOS APIs (`objc2`) + Apple Notarization + Homebrew Tap CI

### Title
**仮想ドライバなしのアプリ別音量・ノッチ・メニューバーを Rust + objc2 で組み、Apple 公証と Homebrew Tap 配布を GitHub Actions で自動化したメモ**

### Target Tags
`Rust` `macOS` `CoreAudio` `GitHubActions` `Homebrew`

### Intro Draft
macOS 向けの常駐ユーティリティを Rust（`objc2`）でネイティブ実装して個人利用していると、次のステップとして「せっかくなら Apple Developer ID で署名・公証し、Homebrew Tap から `brew install --cask` で綺麗に入れられるようにしたい」と思う場面がやってきます。

ところが、ローカル開発の ad-hoc 署名では動いていた機能が、Hardened Runtime（`--options runtime`）を有効にした途端に静かに動かなくなるなど、macOS 特有のつまずきポイントがいくつかありました。特に Apple の **Core Audio Process Tap API** を使ったアプリ別音量ミキサー（`TachyonMixer`）や、Apple Events を使うノッチ／ランチャーではエンタイトルメントの切り分けが必須になります。

この記事では、Rust + `objc2` でネイティブ API を扱うときの勘所と、GitHub Actions（`macos-15`）で 4 本の `.app` を署名・公証・ステープルし、`takyone/homebrew-tap` の Cask を自動更新するまでの実運用パイプラインを整理します。

### Outline
1. **Rust + `objc2` で組んだ 3 つの macOS ネイティブ API メモ**
   - `TachyonMixer`：仮想ドライバを使わない `AudioHardwareCreateProcessTap` のオンデマンド生成・解放
   - `TachyonNotch`：`NSScreen.auxiliaryTopLeftArea` によるノッチ形状取得と、公開 API のみで組む Now Playing／Keep Awake
   - `TachyonBar`：macOS 26 Tahoe の `NSOpenPanel`（Security-Scoped Bookmark）と初回書込前バックアップ
2. **Hardened Runtime でハマったエンタイトルメントの最小設計**
   - `TachyonHub` / `TachyonNotch`：`com.apple.security.automation.apple-events`
   - `TachyonMixer`：`com.apple.security.device.audio-input`（これがないと Process Tap が無音化・拒否される）
   - `TachyonBar`：不要な権限を持たない空の `<dict/>`
3. **GitHub Actions での Apple 公証＆Homebrew Tap 自動更新**
   - 一時キーチェーン作成、App Store Connect API Key（`.p8`）による 2FA なしの `xcrun notarytool submit --wait`
   - `.zip` ではなく `.app` へ `xcrun stapler staple` してから再 zip する手順と `spctl --assess` 検証
   - `homebrew/Casks/tachyon-hub.rb` の `binary` スタンザで `tyhub` CLI を自動リンクする構成と、`HOMEBREW_TAP_TOKEN` による自動更新ジョブ
