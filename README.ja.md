<div align="center">
  <h1>Tachyon Suite</h1>
  <p>日々の macOS 作業を心地よく整えるために、純粋な Rust とネイティブ AppKit で作った 4 本の軽量な個人用 macOS ツール群（人にも AI エージェントにも開かれたローカルファースト設計）</p>
  <p>
    <a href="README.md">English</a> · <a href="README.ja.md"><strong>日本語</strong></a> · <a href="SECURITY.md">Security</a> · <a href="docs/VERIFICATION_PLAN.md">Verification Plan</a> · <a href="docs/CONFIG_PROTOCOL.md">Config Protocol</a>
  </p>
  <p>
    <img src="https://img.shields.io/badge/macOS-14.2%2B%20%7C%20Bar%2026%2B-111827?style=flat-square&logo=apple&logoColor=white" alt="macOS 14.2+ (Bar: macOS 26 Tahoe)" />
    <img src="https://img.shields.io/badge/Rust-Native%20AppKit%20(objc2)-1f2937?style=flat-square&logo=rust&logoColor=white" alt="Rust + Native AppKit" />
    <img src="https://img.shields.io/badge/External%20Crates-23%20Total-0f766e?style=flat-square" alt="外部クレート合計 23" />
    <img src="https://img.shields.io/badge/License-MIT-0f766e?style=flat-square" alt="MIT License" />
  </p>
  <br />
  <img src="apps/tachyon-hub/assets/demo.gif" width="760" alt="TachyonHub デモ：統合 Activity 検索、Disk エクスプローラー、オフライン Vision OCR 付きスクリーンショットエディター" />
</div>

<br />

> [!NOTE]
> **このプロジェクトについて（100% バイブコーディング）**
>
> Tachyon Suite は、日々の macOS 作業を自分好みに楽しむために作った 4 本の小さな個人用ツール群です。コードはすべてバイブコーディング（AI による実装）で書いています。各領域には長年愛されている既存アプリや OSS が数多くあり、それらへの敬意を持ちつつ、手元のワークフローに合わせて小さく組んだツールとして公開しています。
>
> 通常のユニットテストに加え、手元の確認手段として 3 つの検証をローカル Git フックと CI で動かしています。状態遷移を検査する [sTLA+](https://github.com/vjeux/stlaplus)（[`specs/`](specs/) の 7 本）、純粋な Rust ポリシー関数に対する [Verus](https://github.com/verus-lang/verus)（[`crates/tachyon-policy`](crates/tachyon-policy)）、依存・ソース・Mach-O リンクを確認する [`scripts/verify_no_telemetry.sh`](scripts/verify_no_telemetry.sh) です。

---

## 4 つのアプリ

4 本のアプリはひとつの Cargo ワークスペースで管理し、共通基盤クレート（`tachyon-policy` / `tachyon-core` / `tachyon-i18n` / `tachyon-ui`）を共有しています。外部クレートは 4 アプリ合計で 23 個、リリースバイナリ合計は `6.2 MB` です。ネイティブ AppKit（`objc2`）製で、表示言語は English・日本語・System を切り替えられます。

各アプリは単体で完結して動作し、個別の README と独立したバージョンタグ（`hub-v*` / `notch-v*` / `bar-v*` / `mixer-v*`）を持ちます。必要な 1 アプリだけ選んで導入できます。

| アプリ（単体 README） | Bundle ID | 動作環境 | CLI | 役割 |
|---|---|---|---|---|
| [TachyonHub](apps/tachyon-hub/README.ja.md) | `dev.takyone.tachyon-hub` | macOS 14.2+ | `tyhub` | エージェントファーストのランチャー（`⌘Space`）、3 ドメイン統合検索、Disk / Procs / Shots / Vision OCR / Window、ローカル MCP ゲートウェイ |
| [TachyonNotch](apps/tachyon-notch/README.ja.md) | `dev.takyone.tachyon-notch` | macOS 14.2+ | — | MacBook のノッチに馴染む Now Playing、任意の TachyonMixer 連携音量、スリープ防止 / ポモドーロ / タイマー、File Shelf / AirDrop |
| [TachyonBar](apps/tachyon-bar/README.ja.md) | `dev.takyone.tachyon-bar` | macOS 26.0+ (Tahoe) | — | 単一トグルアイコンとすりガラス風フローティングバーで整理するメニューバー管理ツール（書き込み前自動バックアップ付き） |
| [TachyonMixer](apps/tachyon-mixer/README.ja.md) | `dev.takyone.tachyon-mixer` | macOS 14.2+ | — | Apple の Core Audio Process Tap API で動く、仮想ドライバ不要のマスター・アプリ別音量ミキサー（`0%〜150%`） |

---

## スクリーンショット＆デモ

### TachyonHub

<table>
  <tr>
    <td align="center" width="33%">
      <img src="apps/tachyon-hub/assets/preview-launcher.png" alt="TachyonHub ランチャー＆統合 Activity タブ" /><br />
      <sub><b>ランチャー &amp; Activity</b>：アプリ・ブラウザタブ・ウィンドウ・サービス・外部プロバイダーを横断検索</sub>
    </td>
    <td align="center" width="33%">
      <img src="apps/tachyon-hub/assets/preview-disk.png" alt="TachyonHub Disk 容量タブ" /><br />
      <sub><b>Disk エクスプローラー</b>：並列 <code>getattrlistbulk(2)</code> 容量分析＆Spotlight 検索</sub>
    </td>
    <td align="center" width="33%">
      <img src="apps/tachyon-hub/assets/preview-shots.png" alt="TachyonHub Shots エディターと Vision OCR" /><br />
      <sub><b>Shots &amp; オフライン OCR</b>：Spotlight・黒塗り・スクロール撮影・Apple Vision OCR</sub>
    </td>
  </tr>
</table>

### TachyonNotch・TachyonBar・TachyonMixer

<table>
  <tr>
    <td align="center" width="50%">
      <img src="apps/tachyon-notch/assets/demo.gif" alt="TachyonNotch デモ" /><br />
      <sub><b>TachyonNotch</b>：Now Playing・スリープ防止・連携音量操作・File Shelf</sub>
    </td>
    <td align="center" width="50%">
      <img src="apps/tachyon-notch/assets/preview-media.png" alt="TachyonNotch メディア操作" />
      <img src="apps/tachyon-notch/assets/preview-shelf.png" alt="TachyonNotch File Shelf と AirDrop" /><br />
      <sub><b>展開ビュー</b>：TachyonMixer 連携音量スライダー＆ドラッグ対応 AirDrop シェルフ</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="apps/tachyon-bar/assets/demo.gif" alt="TachyonBar フローティングバー整理デモ" /><br />
      <sub><b>TachyonBar</b>（macOS 26 Tahoe）：単一トグルアイコン＆フローティングバー</sub>
    </td>
    <td align="center" width="50%">
      <img src="apps/tachyon-mixer/assets/demo.gif" alt="TachyonMixer アプリ別音量ミキサーデモ" /><br />
      <sub><b>TachyonMixer</b>：マスター音量＆オンデマンド Core Audio Process Tap によるアプリ別音量</sub>
    </td>
  </tr>
</table>

---

## エージェントファーストのアプリランチャー TachyonHub

`TachyonHub` は、ローカルマシンの資源（`Services` / `Context` / `System`）と MCP サーバー管理をひとつのハブにまとめます。人間（`⌘Space` 検索）と AI エージェント（`tyhub` CLI・MCP）が同じリソース層を安全に共有する設計です。

- 3 つの統合リソース層（`Services` / `Context` / `System`）で、開発サーバーや MCP、ブラウザタブ、ウィンドウ、ディスク診断、プロセスを横断検索できます。
- 統合 BM25F + RRF ランキングで、マルチフィールド Okapi BM25F、日本語 CJK / ASCII N-gram、階層一致、ファジー一致を統合します（`k = 60`）。
- IAM ゲートウェイ ACL では明示 Deny 優先とフェイルクローズ、`agent_visibility` 秘匿フィルター、Keychain 連携による秘密値マスクを適用します。
- MCP 2024〜2026 プロトコル Polyfill により、既存の MCP サーバーを最新の `2026-07-28` クライアントへ橋渡しします。
- ローカル HTTP サービスやジョブは、`validate_loopback_http_request` で保護された仮想 MCP ツールとして宣言的に公開できます。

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

## インストールとアップデート

### 方法 1：Homebrew Tap（Apple Silicon・Apple 公証済み）

各アプリは独立した Cask として配布しており、単体で動作します。欲しい 1 アプリだけでも、4 本まとめてでも導入できます。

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

`tachyon-hub` を入れると `tyhub` CLI も自動でリンクされます。

```bash
tyhub ping
tyhub version
tyhub search "clock" --scope services
tyhub config init && tyhub config validate
tyhub update --check --app all
tyhub update --app hub
# MCP stdio サーバー設定: command "tyhub", args ["--mcp"]
```

各アプリのメニューにある「アップデートを確認…」または `tyhub update` を明示的に実行したときだけ GitHub Releases を確認します。起動時やバックグラウンドでの自動通信は行いません。

※ `tachyon-bar` は macOS 26 Tahoe 以降、`tachyon-hub` / `tachyon-notch` / `tachyon-mixer` は macOS 14.2 Sonoma 以降に対応しています。

### 方法 2：ソースからローカルビルド＆インストール

動作要件は macOS 14.2 以降（`TachyonBar` は macOS 26 以降）、Rust toolchain（`cargo`）、Xcode Command Line Tools です。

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

> 旧 `Feather*` アプリからの移行：初回起動時に `tachyon-core` が旧パス（`~/.config/feather-hub` 等）から `Tachyon*` パスへ一度だけ自動でコピーします。既存ファイルの上書きや古いソケット・ブックマーク・シンボリックリンクはスキップされます。

---

## 宣言的な設定ディレクトリ（dotfiles 運用）

Homebrew で単体インストールしたあと、所定のディレクトリへ JSON ファイルを置くだけで環境ごとにカスタマイズできます。GUI の保存操作で `services.d/` の設定ファイルが上書きされることはありません。

- `~/.config/tachyon-hub/services.d/*.json`：ローカルサーバー・MCP・Cron・One-shot の宣言的定義（`tachyonhub.service/v1`）
- `~/.config/tachyon-hub/providers/*.json`：外部アプリ・エージェントの Activity スナップショット（`tachyonhub.provider/v1`）
- `~/.config/tachyon-hub/policies.d/*.json`：ゲートウェイ IAM ACL の追加ルール（複数ファイル間で Deny 優先のフェイルクローズ統合）
- `~/.config/tachyon/language.json`：4 アプリ共通の表示言語設定（`system` / `en` / `ja`）

`tyhub config init` で `0700` ディレクトリと JSON Schema を生成し、`tyhub config validate` で全ファイルを検証できます。詳細は [`docs/CONFIG_PROTOCOL.md`](docs/CONFIG_PROTOCOL.md) と [`schemas/`](schemas/) を参照してください。

---

## Shift-Left 形式検証・日本語 Lint・リリース自動化

100% バイブコーディングで開発を進める上での確認手段として、安全境界や状態遷移の検証をローカルの Git フックと CI に組み込んでいます。

| レイヤー | ツール | 確認対象 | 実行タイミング |
|---|---|---|---|
| 1. 状態遷移モデル | sTLA+（`stla tlc`・Java 不要） | [`specs/`](specs/) の 7 本の `.tla` 仕様（TCC 同意、明示アップデート確認、Gateway IAM、Notch Keep Awake、Bar 書き込み前バックアップ、Mixer Tap） | `pre-commit`（変更仕様）、`pre-push`・CI で全 7 本 |
| 2. 純粋 Rust 証明 | PDD Kit / Verus（`verus --crate-type=lib`） | [`crates/tachyon-policy`](crates/tachyon-policy)（`#![forbid(unsafe_code)]`・依存ゼロ）の機械証明（IAM、タスク、境界クランプ、SemVer 比較、音量ガード） | `crates/tachyon-policy` 変更時の `pre-commit`、`pre-push`・CI |
| 3. 高速ユニットテスト | `cargo test --workspace --locked` | URL / ヘッダー検証、秘密値マスク、`0600` アトミック保存、drop-in 設定読み込み、i18n、各アプリの統合テスト | `pre-commit`（`tachyon-policy`・1 秒未満）、`pre-push`・CI で全体 |
| 4. 静的＆バイナリ検査 | [`scripts/verify_no_telemetry.sh`](scripts/verify_no_telemetry.sh) | `Cargo.lock` 依存検査、ソース検査、`TcpStream` / `curl` 範囲検査、Mach-O の `otool -L` / `nm -u` 検査 | 毎回 `pre-commit`・`pre-push`・CI・リリースビルド |
| 5. 日本語ドキュメント検査 | [`scripts/lint-ja.sh`](scripts/lint-ja.sh) | `textlint`（`preset-ja-technical-writing` + `@textlint-ja/preset-ai-writing` + `prh`）、UI 文言用語検査、`yomiyasu` 連携 | ローカル実行・CI（`ubuntu-latest`） |

ローカルフックの有効化、検証ツールの確認、アプリ別リリース手順は次のコマンドで実行できます。

```bash
# .githooks/pre-commit と .githooks/pre-push を有効化
./scripts/install-hooks.sh

# sTLA+（Java 不要）と Verus の導入状況確認・インストール
./scripts/bootstrap-verify-tools.sh

# 日本語 README・UI 用語の自動チェック
./scripts/lint-ja.sh

# アプリ単体のバージョン更新・CHANGELOG 生成・タグ打ち（例：TachyonBar のみ）
./scripts/release.sh --app bar --bump 0.1.1 --notes --tag
```

検証構成の詳細は [`docs/VERIFICATION_PLAN.md`](docs/VERIFICATION_PLAN.md) と [`SECURITY.md`](SECURITY.md) にまとめています。

---

## 権限のガイド

各アプリは利用者が該当機能を使ったタイミングで macOS 権限を案内します。アプリ内の「権限」メニューから許可状態を確認でき、システム設定も直接開けます。

| アプリ | 権限 | 用途 | システム設定の場所 |
|---|---|---|---|
| TachyonHub | アクセシビリティ（任意） | ウィンドウ整列・切替、自動ペースト（`⌘V`）、スクロール撮影 | プライバシーとセキュリティ → アクセシビリティ |
| TachyonHub | 画面収録（任意） | 範囲／全画面／スクロールスクリーンショット撮影 | プライバシーとセキュリティ → 画面収録とシステムオーディオ録音 |
| TachyonHub | オートメーション（任意） | Safari / Chrome / Brave / Arc のタブ一覧取得・切替 | プライバシーとセキュリティ → オートメーション |
| TachyonNotch | オートメーション（推奨） | Music / Spotify / Safari / Chrome の再生情報取得と操作 | プライバシーとセキュリティ → オートメーション |
| TachyonNotch | アクセシビリティ（任意） | Safari の YouTube / YouTube Music Web App 操作 | プライバシーとセキュリティ → アクセシビリティ |
| TachyonBar | メニューバーアプリ一覧（必須） | `NSOpenPanel` での明示的な `group.com.apple.controlcenter.plist` 選択（書き込み前自動バックアップ） | macOS ネイティブのファイル選択パネル |
| TachyonBar | アクセシビリティ（ドラッグ・クリック時） | `⌘/⌥+ドラッグ` での収納・復元、非表示アイコンのクリック中継 | プライバシーとセキュリティ → アクセシビリティ |
| TachyonMixer | システムオーディオ録音（アプリ別音量時） | Apple Core Audio Process Tap によるアプリ別音量操作（`0%〜150%`・マスター音量は即利用可能） | プライバシーとセキュリティ → 画面収録とシステムオーディオ録音 |

---

## ワークスペース構成

```text
tachyon-suite/
├── crates/
│   ├── tachyon-policy/   # std のみ・#![forbid(unsafe_code)]・Verus/PDD 形式証明
│   ├── tachyon-core/     # 0600 アトミック保存・旧 Feather* 自動移行・TCC・明示アップデート
│   ├── tachyon-i18n/     # NSLocale 連携のコンパイル時検証付き日英ローカライズ
│   └── tachyon-ui/       # 共通ダークガラス AppKit トークン・ウィジェット・音量スライダー
├── apps/
│   ├── tachyon-hub/      # TachyonHub.app + tyhub CLI / MCP ゲートウェイ + 単体 README
│   ├── tachyon-notch/    # TachyonNotch.app + 単体 README
│   ├── tachyon-bar/      # TachyonBar.app + 単体 README
│   └── tachyon-mixer/    # TachyonMixer.app + 単体 README
├── schemas/              # service.schema.json / provider.schema.json (JSON Schema 2020-12)
├── specs/                # 7 本の sTLA+ 状態遷移仕様（.tla + .cfg）
├── entitlements/         # アプリ別 Hardened Runtime エンタイトルメント plist
├── homebrew/Casks/       # github.com/takyone/homebrew-tap へ自動反映される Cask 定義
├── tools/ja-lint/        # textlint + preset-ai-writing + prh の独立設定
├── scripts/              # bundle.sh・release.sh・verify_no_telemetry.sh・lint-ja.sh
└── .githooks/            # Shift-Left pre-commit / pre-push ローカル CI ゲート
```

## License

MIT ライセンスで公開しています（[`LICENSE`](LICENSE)）。Tachyon Suite は独立した個人オープンソースプロジェクトです。
