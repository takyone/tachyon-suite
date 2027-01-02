<div align="center">
  <img src="assets/TachyonMixer.png" width="96" height="96" alt="TachyonMixer アプリアイコン" />
  <h1>TachyonMixer</h1>
  <p>仮想オーディオドライバを使わず Apple 標準の Core Audio Process Tap API で動く、マスター＆アプリ別（<code>0%〜150%</code>）macOS 音量ミキサー</p>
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
  <img src="assets/demo.gif" width="720" alt="TachyonMixer デモ：通話音量を 100% に保ったまま Safari を 45% へ下げて Slack をミュートする操作" />
</div>

<br />

> [!NOTE]
> **TachyonMixer について（100% バイブコーディング）**
>
> TachyonMixer は、オンライン会議の通話は 100% のまま裏のブラウザや音楽だけを静かにするために作った個人用ツールです。コードは 100% バイブコーディング（AI による実装）で書いています。定評ある既存の macOS 音量ミキサーへの敬意を持ちつつ、仮想オーディオドライバなしでシンプルに動く構成にまとめました。
>
> 単体で完結して動作し、音声サンプルはメモリ内で音量計算するだけに使い、保存や送信は行いません。ユニットテストに加え、[`specs/`](../../specs/) の [sTLA+](https://github.com/vjeux/stlaplus) 仕様（`MixerTapSafetyAndPrivacy.tla` / `CommonPermissionsAndNetwork.tla`）、[`crates/tachyon-policy`](../../crates/tachyon-policy) の [Verus](https://github.com/verus-lang/verus)（`pdd-kit`）検証、[`scripts/verify_no_telemetry.sh`](../../scripts/verify_no_telemetry.sh) で Tap ライフサイクルと音量ガードを確認しています。

---

## スクリーンショット

<div align="center">
  <img src="assets/preview.png" width="560" alt="TachyonMixer のポップオーバー：サウンド出力・マスター音量・アプリ別スライダー" /><br />
  <sub><b>マスター &amp; アプリ別ミキサー</b>：出力デバイス切替・マスター音量・オンデマンドのアプリ別ゲイン（<code>0%〜150%</code>）</sub>
</div>

---

## 主な機能

| 機能 | 内容 |
|---|---|
| Core Audio Process Tap API | macOS 14.2 以降の Apple 標準 API（`AudioHardwareCreateProcessTap`）だけを使い、仮想ドライバを入れずにアプリ別音量（`0%〜150%`）とミュートを制御します。 |
| オンデマンド Tap 管理 | 音量を `100%` から変更またはミュートしたアプリにだけ Process Tap を割り当て、`100%` に戻すと即座に解放します。未調整のアプリは OS 標準経路のままで、待機時の負荷は 0% に保たれます。 |
| マスター音量 & 出力切替 | ポップオーバーからシステム全体のマスター音量（`0%〜100%`）、ミュート切替、サウンド出力デバイスの変更をすぐに行えます。 |
| 再生中・最近のアプリ一覧 | 音声を再生中のアプリと最近再生したアプリを表示し、ドラッグやスクロールでそのまま音量を調整できます。 |
| TachyonNotch との音量同期 | [TachyonNotch](../tachyon-notch/README.ja.md) を併用している場合、アプリ別音量とミュート状態をローカルでリアルタイム同期します。 |
| 言語切替 | オプションメニューから English / 日本語 / System を切り替えられます。設定は `~/.config/tachyon/language.json` に保存されます。 |

---

## インストールとアップデート

### Homebrew でインストール（Apple Silicon・Apple 公証済み）

以下のコマンドで TachyonMixer 単体を導入できます。

```bash
brew tap takyone/tap
brew install --cask tachyon-mixer
```

### アップデート方法

GUI メニューまたは CLI から最新の公開版を確認して更新できます。

- GUI メニュー：メニューバーの TachyonMixer アイコンをクリックし、オプションメニューから「アップデートを確認…」を選びます。ユーザーが操作したタイミングだけ GitHub Releases を参照するオンデマンド方式です。
- CLI：以下のコマンドで更新できます。

```bash
# Homebrew から直接更新
brew upgrade --cask tachyon-mixer

# TachyonHub (tyhub) も導入している場合の確認・一括更新
tyhub update --check
tyhub update
```

### ソースからビルド

macOS 14.2 Sonoma 以降、Rust toolchain（`cargo`）、Xcode Command Line Tools が必要です。

```bash
git clone https://github.com/takyone/tachyon-suite.git
cd tachyon-suite
./scripts/bundle.sh mixer --install
```

---

## 設定ファイルと連携

| パス | 役割 |
|---|---|
| `~/Library/Application Support/TachyonMixer/config.json` | アプリ別の音量・ミュート設定（`100%` 以外またはミュート中のアプリのみ保存） |
| `~/.config/tachyon/language.json` | Tachyon Suite 共通の表示言語設定（English / 日本語 / System） |

TachyonMixer は単体で動作します。[TachyonNotch](../tachyon-notch/README.ja.md) を併用すると、`NSDistributedNotificationCenter`（`dev.takyone.tachyon-mixer.*`）で音量状態を双方向に共有できます。ノッチ側からアプリ別音量を操作でき、Core Audio Process Tap は TachyonMixer が単独で管理する設計です。

---

## 操作とジェスチャー

| 操作 | 動作 |
|---|---|
| メニューバーアイコンをクリック | ミキサーポップオーバーの表示切替 |
| マスタースライダーをドラッグ／スクロール | システム全体のマスター音量（`0%〜100%`）を調整 |
| アプリ別スライダーをドラッグ／スクロール | アプリ別音量（`0%〜150%`）を調整 |
| アプリ別スライダーをダブルクリック | 音量を `100%` に戻して Process Tap を解放 |
| スピーカーアイコンをクリック | システム出力または各アプリのミュート切替 |
| 「リセット」 / 「すべてのアプリを 100% にリセット」 | すべてのアプリ別調整を解除し、稼働中の Tap を解放 |

---

## 権限のガイド

マスター音量とサウンド出力の切替は起動直後から利用できます。アプリ別音量機能を使うときに、システムオーディオ録音の権限を案内します。

| 権限 | 区分 | 用途 | システム設定の場所 |
|---|---|---|---|
| システムオーディオ録音 | アプリ別音量時 | Apple Core Audio Process Tap API によるアプリ別のメモリ内音量スケーリング（`0%〜150%`）とミュート | プライバシーとセキュリティ → 画面収録とシステムオーディオ録音 |

---

<div align="center">
  <p>
    <a href="../../README.ja.md"><strong>Tachyon Suite</strong></a> の一部 ·
    <a href="../tachyon-hub/README.ja.md">TachyonHub</a> ·
    <a href="../tachyon-notch/README.ja.md">TachyonNotch</a> ·
    <a href="../tachyon-bar/README.ja.md">TachyonBar</a> ·
    <a href="../../SECURITY.md">Security</a> ·
    <a href="../../LICENSE">MIT License</a>
  </p>
</div>
