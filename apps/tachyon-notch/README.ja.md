<div align="center">
  <img src="assets/TachyonNotch.png" width="96" height="96" alt="TachyonNotch アプリアイコン" />
  <h1>TachyonNotch</h1>
  <p>スリープ防止（AC 接続時の閉じたまま稼働・画面オフ）・タイマー・ポモドーロ・Now Playing・File Shelf と AirDrop を MacBook のノッチに収める、Rust とネイティブ AppKit 製の軽量ツール</p>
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
  <img src="assets/demo.gif" width="720" alt="TachyonNotch デモ：AC 接続時の閉じたまま稼働・画面オフ・再生操作・AirDrop シェルフ" />
</div>

<br />

> [!NOTE]
> **TachyonNotch について（100% バイブコーディング）**
>
> TachyonNotch は、MacBook でのスリープ防止・ポモドーロタイマー・音楽操作・一時ファイル受け渡しをノッチから完結させるために作った個人用ツールです。コードは 100% バイブコーディング（AI による実装）で書いています（待機時 RSS 約 39 MB・公開 API のみ・root 権限不要）。既存の数多くのノッチ系ユーティリティへの敬意を持ちつつ、自分の使い方に合わせて小さくまとめました。
>
> 単体で完結して動作するため、TachyonNotch だけを導入して使えます。ユニットテストに加え、[`specs/`](../../specs/) の [sTLA+](https://github.com/vjeux/stlaplus) 仕様（`NotchPrivacyAndMediaState.tla` / `NotchAwakeAndScreenOff.tla` / `CommonPermissionsAndNetwork.tla`）、[`crates/tachyon-policy`](../../crates/tachyon-policy) の [Verus](https://github.com/verus-lang/verus)（`pdd-kit`）検証、[`scripts/verify_no_telemetry.sh`](../../scripts/verify_no_telemetry.sh) で状態遷移と境界を確認しています。

---

## スクリーンショット

<table>
  <tr>
    <td align="center" width="33%">
      <img src="assets/preview-awake.png" alt="TachyonNotch のスリープ防止パネル" /><br />
      <sub><b>スリープ防止 &amp; 画面オフ</b>：閉じたまま稼働 (AC)・画面オフ・残量 20% 停止・アプリ連動</sub>
    </td>
    <td align="center" width="33%">
      <img src="assets/preview-media.png" alt="TachyonNotch の展開メディア操作画面" /><br />
      <sub><b>Now Playing &amp; 連携音量</b>：複数ソースの再生操作と TachyonMixer 連携スライダー</sub>
    </td>
    <td align="center" width="33%">
      <img src="assets/preview-shelf.png" alt="TachyonNotch の File Shelf と AirDrop 領域" /><br />
      <sub><b>File Shelf &amp; AirDrop</b>：Space をまたぐ一時保管と即時 AirDrop 送信</sub>
    </td>
  </tr>
</table>

---

## 主な機能

| 機能 | 内容 |
|---|---|
| スリープ防止と画面オフ | 公開 IOKit 電源アサーション（root 権限不要）で Mac のスリープを防ぎます。画面スリープの許可・画面オフ・閉じたまま稼働 (AC)・残量 20% 以下での自動停止・ディスク停止防止・アプリ連動トリガーを備えます。 |
| タイマー & ポモドーロ | カウントダウンタイマーとポモドーロ（作業・小休憩・長休憩）を内蔵します。作業中の自動スリープ防止と完了通知に対応しています。 |
| Now Playing 操作 | Apple Music・Spotify・Safari・Chrome・YouTube / YouTube Music Web App の再生情報表示と操作を公開 API で提供します。シークレットウィンドウでは曲名取得も通信も行いません。 |
| File Shelf & AirDrop | ノッチへファイルをドロップして一時保管し、ほかの Space やアプリへそのままドラッグできます。AirDrop 領域へ落とすとすぐに送信できます。 |
| TachyonMixer 連携音量 | [TachyonMixer](../tachyon-mixer/README.ja.md) を併用すると、メディアタブ内でアプリ別音量（`0%〜150%`）を連動操作できます。 |
| 言語切替 | オプションメニューから English / 日本語 / System を切り替えられます。設定は `~/.config/tachyon/language.json` に保存されます。 |

---

## インストールとアップデート

### Homebrew でインストール（Apple Silicon・Apple 公証済み）

以下のコマンドで TachyonNotch 単体を導入できます。

```bash
brew tap takyone/tap
brew install --cask tachyon-notch
```

### アップデート方法

GUI メニューまたは CLI から最新の公開版を確認して更新できます。

- GUI メニュー：ノッチを展開してオプションメニュー（`…`）を開き、「アップデートを確認…」を選びます。ユーザーが操作したタイミングだけ GitHub Releases を参照するオンデマンド方式です。
- CLI：以下のコマンドで更新できます。

```bash
# Homebrew から直接更新
brew upgrade --cask tachyon-notch

# TachyonHub (tyhub) も導入している場合の確認・一括更新
tyhub update --check
tyhub update
```

### ソースからビルド

macOS 14.2 Sonoma 以降、Rust toolchain（`cargo`）、Xcode Command Line Tools が必要です。

```bash
git clone https://github.com/takyone/tachyon-suite.git
cd tachyon-suite
./scripts/bundle.sh notch --install
```

---

## 設定ファイルと連携

| パス | 役割 |
|---|---|
| `~/Library/Application Support/TachyonNotch/power.json` | スリープ防止の各種オプションとアプリ連動トリガー設定 |
| `~/Library/Application Support/TachyonNotch/shelf.json` | File Shelf に保持しているファイルの参照情報 |
| `~/.config/tachyon/language.json` | Tachyon Suite 共通の表示言語設定（English / 日本語 / System） |

TachyonNotch は単体で動作します。[TachyonMixer](../tachyon-mixer/README.ja.md) を併用している場合、設定ファイル `~/Library/Application Support/TachyonMixer/config.json` を参照して音量状態を揃えます。あわせてローカルの `NSDistributedNotificationCenter`（`dev.takyone.tachyon-mixer.*`）経由で変更をリアルタイムに同期する仕組みです。Core Audio Process Tap は TachyonMixer 側だけで管理されます。

---

## キーボードショートカット

ノッチを展開しているときに次のキー操作が使えます。

| ショートカット | 動作 |
|---|---|
| `Tab` / `⇧Tab` | タブ切り替え（メディア / ツール / シェルフ） |
| `⌃Tab` / `⌥Tab` | ツールタブ内のサブタブ切替（タイマー / ポモドーロ / スリープ防止） |
| `Space` | 再生・一時停止（メディア）、開始・一時停止（タイマー・ポモドーロ）、オン・オフ切替（スリープ防止） |
| `S` | ポモドーロのフェーズをスキップ |
| `R` | タイマー・ポモドーロをリセット |
| `Esc` | 展開中のノッチを閉じる |

---

## 権限のガイド

各権限は該当する機能を使うタイミングで案内されます。現在の状態確認とシステム設定の起動は、オプションメニュー（`…`）から行えます。

| 権限 | 区分 | 用途 | システム設定の場所 |
|---|---|---|---|
| オートメーション | 推奨 | Music / Spotify / Safari / Chrome の再生情報取得と操作 | プライバシーとセキュリティ → オートメーション |
| アクセシビリティ | 任意 | Safari 上の YouTube / YouTube Music Web App の曲名・アートワーク・操作 | プライバシーとセキュリティ → アクセシビリティ |
| 通知 | 任意 | タイマー・ポモドーロ・スリープ防止終了の通知表示 | 通知 → TachyonNotch |

---

<div align="center">
  <p>
    <a href="../../README.ja.md"><strong>Tachyon Suite</strong></a> の一部 ·
    <a href="../tachyon-hub/README.ja.md">TachyonHub</a> ·
    <a href="../tachyon-bar/README.ja.md">TachyonBar</a> ·
    <a href="../tachyon-mixer/README.ja.md">TachyonMixer</a> ·
    <a href="../../SECURITY.md">Security</a> ·
    <a href="../../LICENSE">MIT License</a>
  </p>
</div>
