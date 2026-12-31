<div align="center">
  <h1>Tachyon Suite</h1>
  <p>日々の macOS 作業を心地よく整えるために、純粋な Rust とネイティブ AppKit で作った 4 本の軽量な個人用 macOS ツール群（人にも AI エージェントにも開かれたローカルファースト設計）</p>
  <p>
    <a href="README.md">English</a> · <a href="README.ja.md"><strong>日本語</strong></a> · <a href="SECURITY.md">Security</a> · <a href="docs/VERIFICATION_PLAN.md">Verification Plan</a>
  </p>
  <p>
    <img src="https://img.shields.io/badge/macOS-14.2%2B%20%7C%20Bar%2026%2B-111827?style=flat-square&logo=apple&logoColor=white" alt="macOS 14.2+ (Bar: macOS 26 Tahoe)" />
    <img src="https://img.shields.io/badge/Rust-Native%20AppKit%20(objc2)-1f2937?style=flat-square&logo=rust&logoColor=white" alt="Rust + Native AppKit" />
    <img src="https://img.shields.io/badge/External%20Crates-23%20Total-0f766e?style=flat-square" alt="外部クレート合計 23" />
    <img src="https://img.shields.io/badge/License-MIT-0f766e?style=flat-square" alt="MIT License" />
  </p>
  <br />
  <img src="apps/tachyon-hub/assets/demo.gif" width="760" alt="TachyonHub デモ：統合 Activity 検索、Disk エクスプローラー、オフライン Vision OCR 付きスクショエディタ" />
</div>

<br />

> [!NOTE]
> **このプロジェクトについて（100% バイブコーディング）**
>
> Tachyon Suite は、日々の macOS 作業を自分好みに心地よく楽しむために作った 4 本の小さな個人用ツール群で、コードは **100% バイブコーディング（AI による実装）** で書いています。各領域には長年愛されている素晴らしい既存アプリや OSS が数多くあり、それらへの敬意を持ちつつ、自分の手元のワークフローに合わせて小さく組んだ個人用ツールとして公開しています。
>
> 手元の安心材料として、通常のユニットテストに加えて [sTLA+](https://github.com/vjeux/stlaplus) による状態遷移モデル検査（[`specs/`](specs/) の 7 本の仕様）、純粋な Rust ポリシー関数に対する [Verus](https://github.com/verus-lang/verus)（`pdd-kit`）検証（[`crates/tachyon-policy`](crates/tachyon-policy)）、依存・ソース・Mach-O リンク確認スクリプト（[`scripts/verify_no_telemetry.sh`](scripts/verify_no_telemetry.sh)）をローカル Git フックと CI で動かしています。

---

## 4 つのアプリ

4 本すべてのアプリをひとつの Cargo ワークスペースに統合し、共通基盤クレート（`tachyon-policy` / `tachyon-core` / `tachyon-i18n` / `tachyon-ui`）を共有しています。**4 アプリ合計でも外部クレートは 23 個・リリースバイナリ合計わずか `6.2 MB`**、ネイティブ AppKit（`objc2`）・待機時ほぼゼロ CPU・アプリ内の **英語 / 日本語 / System** 即時切替に対応しています。**各アプリはすべて単体で完結して動作する**ため、必要な 1 アプリだけ入れて使う運用にも対応しています。

| アプリ | Bundle ID | 動作環境 | CLI | 役割 |
|---|---|---|---|---|
| **TachyonHub** | `dev.takyone.tachyon-hub` | macOS 14.2+ | `tyhub` | エージェントファーストのランチャー（`⌘Space`）、3 ドメイン（`Services` / `Context` / `System`）統合検索、Disk / Procs / Shots / Vision OCR / Window、ローカル MCP Polyfill ゲートウェイ |
| **TachyonNotch** | `dev.takyone.tachyon-notch` | macOS 14.2+ | — | MacBook のノッチに馴染む Now Playing・任意の TachyonMixer 連携音量操作・Keep Awake / ポモドーロ / タイマー・File Shelf / AirDrop |
| **TachyonBar** | `dev.takyone.tachyon-bar` | macOS 26.0+ (Tahoe) | — | 1 つのトグルアイコンとすりガラス風フローティングバーで整理するミニマルなメニューバー管理ツール（書込前自動バックアップ付き） |
| **TachyonMixer** | `dev.takyone.tachyon-mixer` | macOS 14.2+ | — | Apple の Core Audio Process Tap API で動く、仮想ドライバ不要の Master＆アプリ別音量ミキサー（`0%〜150%`） |

---

## スクリーンショット＆デモ

### TachyonHub — ランチャー・ディスク容量分析・OCR スクショエディタ

<table>
  <tr>
    <td align="center" width="33%">
      <img src="apps/tachyon-hub/assets/preview-launcher.png" alt="TachyonHub ランチャー＆統合 Activity タブ" /><br />
      <sub><b>ランチャー &amp; Activity</b> — アプリ・ブラウザタブ・ウィンドウ・サービス・外部プロバイダーを横断検索</sub>
    </td>
    <td align="center" width="33%">
      <img src="apps/tachyon-hub/assets/preview-disk.png" alt="TachyonHub Disk 容量タブ" /><br />
      <sub><b>Disk エクスプローラー</b> — 並列 <code>getattrlistbulk(2)</code> 容量分析＆Spotlight 検索</sub>
    </td>
    <td align="center" width="33%">
      <img src="apps/tachyon-hub/assets/preview-shots.png" alt="TachyonHub Shots エディタと Vision OCR" /><br />
      <sub><b>Shots &amp; オフライン OCR</b> — Spotlight・黒塗り・スクロール撮影・Apple Vision OCR</sub>
    </td>
  </tr>
</table>

### TachyonNotch・TachyonBar・TachyonMixer

<table>
  <tr>
    <td align="center" width="50%">
      <img src="apps/tachyon-notch/assets/demo.gif" alt="TachyonNotch デモ" /><br />
      <sub><b>TachyonNotch</b> — Now Playing・Keep Awake・連携音量操作・File Shelf</sub>
    </td>
    <td align="center" width="50%">
      <img src="apps/tachyon-notch/assets/preview-media.png" alt="TachyonNotch メディア操作" />
      <img src="apps/tachyon-notch/assets/preview-shelf.png" alt="TachyonNotch File Shelf と AirDrop" /><br />
      <sub><b>展開ビュー</b> — TachyonMixer 連携音量スライダー＆ドラッグ対応 AirDrop シェルフ</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="apps/tachyon-bar/assets/demo.gif" alt="TachyonBar フローティングバー整理デモ" /><br />
      <sub><b>TachyonBar</b>（macOS 26 Tahoe） — 単一トグルアイコン＆フローティングバー</sub>
    </td>
    <td align="center" width="50%">
      <img src="apps/tachyon-mixer/assets/demo.gif" alt="TachyonMixer アプリ別音量ミキサーデモ" /><br />
      <sub><b>TachyonMixer</b> — Master 音量＆オンデマンド Core Audio Process Tap によるアプリ別音量</sub>
    </td>
  </tr>
</table>

---

## エージェントファーストのアプリランチャー：TachyonHub

`TachyonHub` は、ローカルマシンの資源（`Services` / `Context` / `System`）と MCP サーバー管理をひとつのハブに外出しすることで、**人間（`⌘Space` からの統合 BM25F+RRF 検索）** と **AI エージェント（`tyhub` CLI・`hub_search` MCP ツール）** が同じリソース層を安全に共有できるよう設計しています。

- **3 つの統合リソース層（`Services` / `Context` / `System`）**: ローカル開発サーバーや MCP エンドポイント（`Services`）、ブラウザタブ・ウィンドウ・クリップボード・一時スクショ・外部プロバイダー（`Context`）、ディスク診断・プロセス・macOS 設定（`System`）を横断検索。
- **統合 BM25F + RRF ランキング**: マルチフィールド Okapi BM25F、日本語 CJK / ASCII N-gram、階層グループ一致、ファジー一致、任意のループバック専用ローカル埋め込みを Reciprocal Rank Fusion（`k = 60`）で統合。
- **IAM ゲートウェイ ACL & シークレット保護**: エージェント別プロファイル（明示 Deny 優先・未許可はフェイルクローズ）、`agent_visibility`（`default` / `hidden` / `redacted`）、Keychain 連携による秘密値の注入とレスポンス自動マスク。
- **MCP 2024–2026 プロトコル Polyfill**: 既存の `2024-11-05`〜`2025-11-25` MCP サーバーを最新の `2026-07-28` クライアントへ橋渡しし、有界な非同期 `PolyfillTaskStore`・構造化出力リフト・オフラインアイコン検証を提供。
- **Non-MCP Virtual Services**: ローカル HTTP サービスやジョブを `validate_loopback_http_request` で保護された仮想 MCP ツールとして宣言的に公開。

```mermaid
flowchart LR
    Human["人間 (⌘Space ランチャー · 日英対応)"] --> Ranker["統合 BM25F + RRF 検索エンジン"]
    Agent["AI エージェント (tyhub CLI · MCP stdio)"] --> Socket["0600 ローカル Unix ソケット (getpeereid)"]
    Socket --> Gateway["IAM ゲートウェイ ACL & 秘密値マスク"]
    Gateway --> Ranker
    Gateway --> Polyfill["MCP 2024-2026 Polyfill & Virtual Services"]

    Ranker --> Services["Services (ローカル MCP・開発ジョブ)"]
    Ranker --> Context["Context (タブ・ウィンドウ・Shots・外部連携)"]
    Ranker --> System["System (ディスク診断・プロセス・設定)"]
    Polyfill --> Services
```

---

## インストール

### 方法 1：Homebrew Tap（Apple Silicon・Apple 公証済み）

各アプリは独立した Cask として配布しており単体で動作します。欲しい 1 アプリだけでも、4 本まとめてでも導入できます：

```bash
brew tap takyone/tap

# 必要な 1 アプリだけ入れる例（TachyonHub 単体 / TachyonNotch 単体など）
brew install --cask tachyon-hub
# brew install --cask tachyon-notch
# brew install --cask tachyon-bar
# brew install --cask tachyon-mixer

# 4 本まとめて入れる場合
brew install --cask tachyon-hub tachyon-notch tachyon-bar tachyon-mixer
```

`tachyon-hub` を入れると **`tyhub`** CLI も自動でリンクされます。

```bash
tyhub ping
tyhub search "clock" --scope services
tyhub procs --limit 10
tyhub disk diagnose
tyhub activity list --state active --json
# MCP stdio サーバー設定: command "tyhub", args ["mcp"]
```

※ `tachyon-bar` は macOS 26 Tahoe 以降、`tachyon-hub` / `tachyon-notch` / `tachyon-mixer` は macOS 14.2 Sonoma 以降に対応しています。

### 方法 2：ソースからローカルビルド＆インストール

動作要件：macOS 14.2 以降（`TachyonBar` は macOS 26 以降）、Rust toolchain（`cargo`）、Xcode Command Line Tools。

```bash
git clone https://github.com/takyone/tachyon-suite.git
cd tachyon-suite

# 全ワークスペースのユニットテストを実行
RUSTFLAGS="-D warnings" cargo test --workspace --locked

# 1 アプリだけビルド＆インストール（hub | notch | bar | mixer）
./scripts/bundle.sh hub --install

# 4 アプリすべてを一括ビルド・署名・/Applications 配置・~/.local/bin/tyhub リンク
./scripts/bundle.sh all --install
```

> **旧 `Feather*` アプリからの移行について：** 初回起動時に `tachyon-core` が旧パス（`~/.config/feather-hub` / `~/.config/feather-cast`、`~/Library/Application Support/Feather{Hub,Notch,Bar,Mixer}`）から `Tachyon*` パスへ一度だけ安全に自動コピーします（既存ファイルの上書きや古いソケット・シンボリックリンクのコピーはスキップされます）。

---

## Shift-Left 形式検証とローカルファースト CI

100% バイブコーディングで開発を進める上での確認手段として、重要な安全境界や状態遷移の検証をローカルの Git フック（Shift-Left）と CI に組み込んでいます。

| レイヤー | ツール | 確認対象 | 実行タイミング |
|---|---|---|---|
| **1. 状態遷移モデル** | **sTLA+**（`stla tlc`・Java 不要） | [`specs/`](specs/) の 7 本の `.tla` 仕様（TCC 同意、Gateway IAM & Polyfill タスク、Notch Keep Awake / メディア状態、Bar 書込前バックアップ、Mixer Tap ライフサイクル） | `pre-commit`（ステージ済み仕様）、`pre-push`・CI で全 7 本 |
| **2. 純粋 Rust 証明** | **PDD Kit / Verus**（`verus --crate-type=lib`） | [`crates/tachyon-policy`](crates/tachyon-policy)（`#![forbid(unsafe_code)]`・依存ゼロ）の 39 本の機械証明（IAM 優先順位、タスク終端不変性、境界クランプ、ウィンドウ収まり、プロセス・音量ガード） | `crates/tachyon-policy` 変更時の `pre-commit`、`pre-push`・CI |
| **3. 高速ユニットテスト** | `cargo test --workspace --locked` | URL / ヘッダー検証、秘密値マスク、`0600` アトミック保存、i18n、各アプリの統合テスト | `pre-commit`（`tachyon-policy`・1 秒未満）、`pre-push`・CI で全体 |
| **4. 静的＆バイナリ検査** | [`scripts/verify_no_telemetry.sh`](scripts/verify_no_telemetry.sh) | `Cargo.lock` 依存検査、ソース検査、`TcpStream` ループバック限定・`curl` 範囲検査、Mach-O バイナリの `otool -L` / `nm -u` 検査 | 毎回 `pre-commit`・`pre-push`・CI・リリースビルド |

ローカル Git フックの有効化と検証ツールの確認：

```bash
# .githooks/pre-commit と .githooks/pre-push を有効化
./scripts/install-hooks.sh

# sTLA+（Java 不要）と Verus の導入状況確認・インストール（Apple Silicon / Linux）
./scripts/bootstrap-verify-tools.sh

# 静的＆バイナリ境界チェックを手動実行
./scripts/verify_no_telemetry.sh --workspace
```

検証構成の詳細は [`docs/VERIFICATION_PLAN.md`](docs/VERIFICATION_PLAN.md) と [`SECURITY.md`](SECURITY.md) をご覧ください。

---

## 権限のガイド

各アプリは利用者が該当機能を使ったタイミングで macOS 権限を案内し、アプリ内の **Permissions（権限）** メニューから現在の状態確認とシステム設定への 1 クリック移動ができます。

| アプリ | 権限 | 用途 | システム設定の場所 |
|---|---|---|---|
| **TachyonHub** | アクセシビリティ *(任意)* | ウィンドウ整列・切替、自動貼付（`⌘V`）、スクロール撮影 | プライバシーとセキュリティ → **アクセシビリティ** |
| **TachyonHub** | 画面収録 *(任意)* | 範囲／全画面／スクロールスクリーンショット撮影 | プライバシーとセキュリティ → **画面収録とシステムオーディオ録音** |
| **TachyonHub** | オートメーション *(任意)* | Safari / Chrome / Brave / Arc のタブ一覧取得・切替 | プライバシーとセキュリティ → **オートメーション** |
| **TachyonNotch** | オートメーション *(推奨)* | Music / Spotify / Safari / Chrome の再生情報取得と操作 | プライバシーとセキュリティ → **オートメーション** |
| **TachyonNotch** | アクセシビリティ *(任意)* | Safari の YouTube / YouTube Music Web App 操作 | プライバシーとセキュリティ → **アクセシビリティ** |
| **TachyonBar** | メニューバーアプリ一覧 *(必須)* | `NSOpenPanel` での明示的な `group.com.apple.controlcenter.plist` 選択（初回書込前に自動バックアップ） | macOS ネイティブのファイル選択パネル |
| **TachyonBar** | アクセシビリティ *(ドラッグ・クリック時)* | `⌘/⌥+ドラッグ` での収納・復元、非表示アイコンのクリック中継 | プライバシーとセキュリティ → **アクセシビリティ** |
| **TachyonMixer** | システムオーディオ録音 *(アプリ別音量時)* | Apple Core Audio Process Tap によるアプリ別音量操作（`0%〜150%`・Master 音量は即利用可能） | プライバシーとセキュリティ → **画面収録とシステムオーディオ録音** |

---

## ワークスペース構成

```text
tachyon-suite/
├── crates/
│   ├── tachyon-policy/   # std のみ・#![forbid(unsafe_code)]・Verus/PDD 形式証明
│   ├── tachyon-core/     # 0600 アトミック保存・旧 Feather* 自動移行・TCC・IPC 定数
│   ├── tachyon-i18n/     # NSLocale 連携のコンパイル時検証付き日英ローカライズ
│   └── tachyon-ui/       # 共通ダークガラス AppKit トークン・ウィジェット・音量スライダー・オフラインアイコン
├── apps/
│   ├── tachyon-hub/      # TachyonHub.app + tyhub CLI / MCP ゲートウェイ
│   ├── tachyon-notch/    # TachyonNotch.app
│   ├── tachyon-bar/      # TachyonBar.app
│   └── tachyon-mixer/    # TachyonMixer.app
├── specs/                # 7 本の sTLA+ 状態遷移仕様（.tla + .cfg）
├── entitlements/         # アプリ別 Hardened Runtime エンタイトルメント plist
├── homebrew/Casks/       # github.com/takyone/homebrew-tap へ自動反映される Cask 定義
├── scripts/              # bundle.sh・verify_no_telemetry.sh・フック＆リリース下書き生成
└── .githooks/            # Shift-Left pre-commit / pre-push ローカル CI ゲート
```

## License

MIT — [`LICENSE`](LICENSE) を参照してください。Tachyon Suite は独立した個人オープンソースプロジェクトです。
