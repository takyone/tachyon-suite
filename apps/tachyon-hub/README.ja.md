<div align="center">
  <img src="assets/TachyonHub.png" width="96" height="96" alt="TachyonHub アプリアイコン" />
  <h1>TachyonHub</h1>
  <p>純粋な Rust とネイティブ AppKit で作った、ローカルファーストの macOS ランチャー兼 Agent-First MCP ゲートウェイ</p>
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
  <img src="assets/demo.gif" width="760" alt="TachyonHub デモ：統合 Activity 検索、Disk エクスプローラー、オフライン Apple Vision OCR 付きスクリーンショットエディター" />
</div>

<br />

> [!NOTE]
> **TachyonHub について（100% バイブコーディング）**
>
> TachyonHub は、日々の macOS 作業と AI エージェント連携を心地よく整えるために作った個人用ツールです。コードは 100% バイブコーディング（AI による実装）で書いています。長年愛されている既存ランチャーやユーティリティへの敬意を持ちつつ、自分の習慣に合わせて小さく組んでいます。
>
> 単体で完結して動作するため、TachyonHub だけを導入して使えます。ユニットテストに加え、[`specs/`](../../specs/) の [sTLA+](https://github.com/vjeux/stlaplus) 仕様（`HubPrivacyAndConsent.tla` / `HubGatewayAndPolyfillTasks.tla` / `CommonPermissionsAndNetwork.tla`）、[`crates/tachyon-policy`](../../crates/tachyon-policy) の [Verus](https://github.com/verus-lang/verus)（`pdd-kit`）検証、[`scripts/verify_no_telemetry.sh`](../../scripts/verify_no_telemetry.sh) で安全境界を確認しています。

---

## スクリーンショット

<table>
  <tr>
    <td align="center" width="33%">
      <img src="assets/preview-launcher.png" alt="TachyonHub ランチャーと統合 Activity タブ" /><br />
      <sub><b>ランチャー &amp; Activity</b>：アプリ・ブラウザタブ・ウィンドウ・サービス・外部プロバイダーを横断検索</sub>
    </td>
    <td align="center" width="33%">
      <img src="assets/preview-disk.png" alt="TachyonHub Disk エクスプローラー" /><br />
      <sub><b>Disk エクスプローラー</b>：並列 <code>getattrlistbulk(2)</code> によるフォルダー容量分析と Spotlight 検索</sub>
    </td>
    <td align="center" width="33%">
      <img src="assets/preview-shots.png" alt="TachyonHub Shots エディターとオフライン Vision OCR" /><br />
      <sub><b>Shots &amp; オフライン OCR</b>：スポットライト・黒塗り・スクロール撮影・Apple Vision OCR</sub>
    </td>
  </tr>
</table>

---

## 主な機能

| 領域 | 内容 |
|---|---|
| 3 ドメイン統合検索 | `Services`・`Context`・`System` を Okapi BM25F・CJK/ASCII N-gram・RRF（`k = 60`）で横断検索します。任意でループバック限定のローカル埋め込みも併用できます。 |
| Disk エクスプローラー | 並列 `getattrlistbulk(2)` でフォルダー容量を素早く集計します。Spotlight 検索やキャッシュ診断、安全なゴミ箱移動に対応しています。 |
| プロセス監視 (`Procs`) | 起動中のアプリとプロセスの CPU 使用率・`phys_footprint` メモリを一覧表示します。 |
| クリップボード & Shots | クリップボード履歴と自動期限切れの一時スクリーンショット管理機能を備えます。注釈エディター・固定ヘッダー対応スクロール撮影・オフライン Apple Vision OCR が使えます。 |
| ウィンドウ整列 | Carbon ホットキーで左右半分・4 分割・最大化・中央配置・マルチディスプレイ移動を行えます。 |
| ジョブ & サービス管理 | One-Shot・ローカル開発サーバー・ローカル MCP サーバー・Cron ジョブの起動、ログ閲覧、ループバック疎通確認に対応します。 |
| ローカル MCP ゲートウェイ | `0600` Unix ソケット（`getpeereid` 検証）と `tyhub --mcp` を提供します。IAM ACL・Keychain 秘密値マスク・MCP `2024-11-05`〜`2026-07-28` Polyfill・Virtual Services を備えます。 |
| 言語切替 | アプリ内メニューから English / 日本語 / System を切り替えられます。設定は `~/.config/tachyon/language.json` に保存されます。 |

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
| `⇧⌘V` | クリップボード & Shots ドロワーを開く |
| `⇧⌘2` | 範囲スクリーンショット撮影と注釈エディター |
| `⌃⇧⎋` | プロセス管理 (`Procs`) を開く |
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
