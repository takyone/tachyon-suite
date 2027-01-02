<div align="center">
  <img src="assets/TachyonHub.png" width="96" height="96" alt="TachyonHub アプリアイコン" />
  <h1>TachyonHub</h1>
  <p>純粋な Rust とネイティブ AppKit で作った、横断検索・タスク管理・容量整理・クリップボード履歴・ローカル MCP ゲートウェイ統合 macOS ランチャー</p>
  <p>
    <a href="README.md">English</a> · <a href="README.ja.md"><strong>日本語</strong></a> · <a href="../../README.ja.md">Tachyon Suite</a>
  </p>
  <p>
    <img src="https://img.shields.io/badge/macOS-14.2%2B-111827?style=flat-square&logo=apple&logoColor=white" alt="macOS 14.2+" />
    <img src="https://img.shields.io/badge/Rust-Native%20AppKit%20(objc2)-1f2937?style=flat-square&logo=rust&logoColor=white" alt="Rust + Native AppKit" />
    <img src="https://img.shields.io/badge/Standalone-Single%20App-0f766e?style=flat-square" alt="単体動作" />
    <img src="https://img.shields.io/badge/License-MIT-0f766e?style=flat-square" alt="MIT License" />
  </p>
  <br />
  <img src="assets/demo.gif" width="760" alt="TachyonHub デモ：タブ横断検索、プロセス監視と強制終了、Disk エクスプローラー、一時スクショ OCR" />
</div>

<br />

> [!NOTE]
> **TachyonHub について（100% バイブコーディング）**
>
> TachyonHub は、日々の macOS 作業と AI エージェント連携を心地よく整えるために作った個人用ツールです。コードは 100% バイブコーディング（AI による実装）で書いています。長年愛されている既存ランチャーやユーティリティへの敬意を持ちつつ、自分の習慣に合わせて小さく組んでいます（待機時 RSS 約 37 MB・CPU 0.0%）。
>
> 単体で完結して動作するため、TachyonHub だけを導入して使えます。ユニットテストに加え、[`specs/`](../../specs/) の [sTLA+](https://github.com/vjeux/stlaplus) 仕様（`HubPrivacyAndConsent.tla` / `HubGatewayAndPolyfillTasks.tla` / `CommonPermissionsAndNetwork.tla`）、[`crates/tachyon-policy`](../../crates/tachyon-policy) の [Verus](https://github.com/verus-lang/verus)（`pdd-kit`）検証、[`scripts/verify_no_telemetry.sh`](../../scripts/verify_no_telemetry.sh) で安全境界を確認しています。

---

## スクリーンショット

<table>
  <tr>
    <td align="center" width="50%">
      <img src="assets/preview-launcher.png" alt="TachyonHub ランチャーと統合 Activity タブ" /><br />
      <sub><b>1. 横断検索（<code>⌥Space</code>）</b>：アプリ・ブラウザタブ・ウィンドウ・サービス・外部プロバイダー</sub>
    </td>
    <td align="center" width="50%">
      <img src="assets/preview-procs.png" alt="TachyonHub プロセス監視 Procs タブ" /><br />
      <sub><b>2. タスク管理（<code>⌃⇧⎋</code> Procs）</b>：CPU・<code>phys_footprint</code> メモリ監視と安全な終了・強制終了</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="assets/preview-disk.png" alt="TachyonHub Disk エクスプローラー" /><br />
      <sub><b>3. 容量整理（<code>System › Disk</code>）</b>：並列 <code>getattrlistbulk(2)</code> 分析とキャッシュ削除</sub>
    </td>
    <td align="center" width="50%">
      <img src="assets/preview-shots.png" alt="TachyonHub Shots エディターとオフライン Vision OCR" /><br />
      <sub><b>4. 履歴 &amp; Shots（<code>⇧⌘V</code> / <code>⇧⌘2</code>）</b>：クリップボード履歴・一時スクショ黒塗り・Vision OCR</sub>
    </td>
  </tr>
</table>

---

## 主な機能

| 領域 | 内容 |
|---|---|
| 3 ドメイン横断検索（`⌥Space`） | アプリ・ブラウザタブ（Safari / Chrome / Brave / Arc）・ウィンドウ・サービス・外部プロバイダーを Okapi BM25F・CJK/ASCII N-gram・RRF（`k = 60`）で検索します。 |
| タスク管理（`⌃⇧⎋` `Procs`） | 起動中のアプリとプロセスを CPU 使用率や `phys_footprint` メモリ順に一覧表示します。重いプロセスを終了・強制終了でき、自身と OS 必須プロセスは誤終了から保護します。 |
| ディスク容量整理（`Disk`） | 並列 `getattrlistbulk(2)` でフォルダー容量を素早く集計します。Spotlight 検索、ビルドキャッシュ診断、安全なゴミ箱移動に対応しています。 |
| クリップボード履歴（`⇧⌘V`） | テキストと画像のコピー履歴をローカルに保持し、検索してすぐ再ペーストできます。自動期限切れにも対応しています。 |
| ウィンドウ整列 | Carbon ホットキーで左右半分・4 分割・最大化・中央配置・マルチディスプレイ移動を行えます。 |
| 一時スクショ & OCR（`⇧⌘2`） | デスクトップを汚さずに自動期限切れのスクリーンショットを撮れます。注釈エディター・固定ヘッダー対応スクロール撮影・オフライン Apple Vision OCR が使えます。 |
| ジョブ & ローカル MCP ゲートウェイ | One-Shot・ローカル開発サーバー・Cron・下流 MCP サーバーを 1 箇所で管理し、`tyhub --mcp` から複数の AI エージェントへ共有できます。 |
| 言語切替 | アプリ内メニューから English / 日本語 / System を切り替えられます。設定は `~/.config/tachyon/language.json` に保存されます。 |

---

## ローカル MCP ゲートウェイ

<div align="center">
  <img src="assets/demo-mcp.gif" width="760" alt="TachyonHub ローカル MCP ゲートウェイデモ" />
</div>

<br />

Claude Code・Antigravity・Codex・Gemini CLI など複数の AI クライアントに、次の 1 ブロックだけを登録して下流のローカル MCP サーバーを共有できます。

```json
{
  "mcpServers": {
    "tachyonhub": {
      "command": "/opt/homebrew/bin/tyhub",
      "args": ["--mcp"]
    }
  }
}
```

- 公開モード（`gateway_expose`）：`lazy`（メタツール 2 本だけを公開して初期コンテキストを一定化）、`direct`（`gw__<server>__<tool>` として直接展開）、`off` をサーバーごとに選べます。
- セキュリティと Polyfill：`policies.d/` のクライアント別 IAM ACL（明示 Deny 優先）と Keychain 秘密値注入・`[REDACTED]` マスクを備えています。非 MCP ローカル HTTP/CLI の仮想サービス化や、MCP `2024-11-05`〜`2026-07-28` Polyfill にも対応しています。
Apple M5（Rust release ビルド）での実測ベンチマークは以下のとおりです。

| 計測項目 | 直接接続 | TachyonHub 経由 | 備考 |
|---|---|---|---|
| 初期 `tools/list`（5 サーバー / 40 ツール） | 17,577 B（推定 4,395 tok） | 1,453 B（推定 364 tok） | `lazy` モードで -91.7%（O(1) 一定） |
| 3 エージェント × 5 サーバーの下流 RSS | 204.98 MB（15 本） | 68.33 MB（5 本） | 共有 Standby プールで -66.7% |
| 定常 1 呼出レイテンシ p50（Stdio / HTTP） | 0.03 ms / 0.23 ms | 0.16 ms / 0.34 ms | IPC 追加遅延 +0.14 ms / +0.12 ms |
| 公開 LiveMCPBench（69 サーバー / 525 ツール） | Recall@1 43.6%（BM25） | Recall@1 52.1% | オフライン検索で +8.5 pt（中央値 65 µs） |

既存の設定を書き換えずに手元の Mac で再現計測できます。

```bash
cargo test --release -p tachyon-hub bench_gateway_vs_direct_comprehensive -- --ignored --nocapture
```

---

## インストールとアップデート

### Homebrew でインストール（Apple Silicon・Apple 公証済み）

以下のコマンドで TachyonHub 単体を導入できます。

```bash
brew tap takyone/tap
brew install --cask tachyon-hub
```

導入時に `tyhub` CLI も自動でリンクされます。

```bash
tyhub ping
tyhub search "clock" --scope services
tyhub procs --limit 10
tyhub disk diagnose
tyhub activity list --state active --json
# MCP stdio サーバー起動: tyhub --mcp
```

### アップデート方法

GUI と CLI のどちらからでも最新の公開版を確認して更新できます。

- GUI メニュー：メニューバーの TachyonHub アイコンから「アップデートを確認…」を選びます。ユーザーが操作したタイミングだけ GitHub Releases を参照するオンデマンド方式です。
- CLI：以下のコマンドで確認と更新を行えます。

```bash
# 最新リリースの有無を確認
tyhub update --check

# Homebrew Cask を更新
tyhub update

# Homebrew から直接更新する場合
brew upgrade --cask tachyon-hub
```

### ソースからビルド

macOS 14.2 Sonoma 以降、Rust toolchain（`cargo`）、Xcode Command Line Tools が必要です。

```bash
git clone https://github.com/takyone/tachyon-suite.git
cd tachyon-suite
./scripts/bundle.sh hub --install
```

---

## 宣言的な設定ディレクトリ規約

TachyonHub の設定は `~/.config/tachyon-hub/`（`0700` ディレクトリ、`0600` アトミック書き込み）に JSON で配置します。ドロップイン用フォルダーに分かれているため、dotfiles 管理や外部ツール連携がすっきり収まります。

| パス | 役割 |
|---|---|
| `~/.config/tachyon-hub/config.json` | ホットキー・クリップボードや Shots の保持期限・ローカル埋め込み・Agent API 設定 |
| `~/.config/tachyon-hub/jobs.json` | TachyonHub の GUI から登録・編集したジョブ定義 |
| `~/.config/tachyon-hub/services.d/*.json` | ドロップイン型のサービス定義（`tachyonhub.service/v1`、GUI 編集の `jobs.json` と分離して統合） |
| `~/.config/tachyon-hub/providers/*.json` | 外部 Activity プロバイダーのスナップショット（`tachyonhub.provider/v1`、`kqueue` で即時監視） |
| `~/.config/tachyon-hub/policies.d/*.json` | ドロップイン型の IAM ACL 断片（`tachyonhub.gateway.policy/v1`、明示 Deny 優先で統合） |
| `~/.config/tachyon/language.json` | Tachyon Suite 共通の表示言語設定（English / 日本語 / System） |

設定パスの確認、初期ひな型の生成、構文とポリシーの検証は `tyhub config` から実行できます。

```bash
tyhub config paths
tyhub config init
tyhub config validate
```

各 JSON スキーマの詳細は [`docs/CONFIG_PROTOCOL.md`](../../docs/CONFIG_PROTOCOL.md) と [`docs/PROVIDER_PROTOCOL.md`](../../docs/PROVIDER_PROTOCOL.md) を参照してください。

---

## キーボードショートカット

| ショートカット | 動作 |
|---|---|
| `⌥Space`（初期値・`⌘Space` へ切替可） | ランチャーの表示切替 |
| `⌃⇧⎋` | プロセス管理（`Procs` タスク管理）を開く |
| `⇧⌘V` | クリップボード & Shots ドロワーを開く |
| `⇧⌘2` | 範囲スクリーンショット撮影と注釈エディター |
| `⌘,` | 設定ウィンドウを開く |
| `⌘E` | ジョブ & サービス管理を開く |
| `⌘G` | MCP ゲートウェイ設定を開く |
| `⌃⌥←` / `→` / `↑` / `↓` | ウィンドウを左・右・上・下半分へ整列 |
| `⌃⌥↩` / `⌃⌥C` / `⌃⌥⌫` | 最大化・中央配置・元のサイズへ復元 |
| `⌃⌥U` / `I` / `J` / `K` | 左上・右上・左下・右下の 4 分割へ整列 |
| `⌃⌥⌘←` / `→` | 前・次のディスプレイへウィンドウを移動 |

---

## 権限のガイド

各権限は対応する機能を初めて使ったタイミングで案内されます。現在の許可状態はアプリ内の「権限」メニューから確認でき、システム設定を直接開けます。

| 権限 | 区分 | 用途 | システム設定の場所 |
|---|---|---|---|
| アクセシビリティ | 任意 | ウィンドウ整列・ウィンドウ切替・自動ペースト（`⌘V`）・スクロール撮影 | プライバシーとセキュリティ → アクセシビリティ |
| 画面収録 | 任意 | 範囲・全画面・スクロールスクリーンショット撮影 | プライバシーとセキュリティ → 画面収録とシステムオーディオ録音 |
| オートメーション | 任意 | Safari / Chrome / Brave / Arc のタブ一覧取得と切替 | プライバシーとセキュリティ → オートメーション |

---

<div align="center">
  <p>
    <a href="../../README.ja.md"><strong>Tachyon Suite</strong></a> の一部 ·
    <a href="../tachyon-notch/README.ja.md">TachyonNotch</a> ·
    <a href="../tachyon-bar/README.ja.md">TachyonBar</a> ·
    <a href="../tachyon-mixer/README.ja.md">TachyonMixer</a> ·
    <a href="../../SECURITY.md">Security</a> ·
    <a href="../../LICENSE">MIT License</a>
  </p>
</div>
