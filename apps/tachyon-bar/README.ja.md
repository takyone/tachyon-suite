<div align="center">
  <img src="assets/TachyonBar.png" width="96" height="96" alt="TachyonBar アプリアイコン" />
  <h1>TachyonBar</h1>
  <p>隠したメニューバー項目を 1 つのトグルと 1 行フローティングバーから直接操作できる、macOS 26 Tahoe 向け軽量整理ツール（純粋な Rust &amp; ネイティブ AppKit）</p>
  <p>
    <a href="README.md">English</a> · <a href="README.ja.md"><strong>日本語</strong></a> · <a href="../../README.ja.md">Tachyon Suite</a>
  </p>
  <p>
    <img src="https://img.shields.io/badge/macOS-26.0%2B%20Tahoe-111827?style=flat-square&logo=apple&logoColor=white" alt="macOS 26.0+ Tahoe" />
    <img src="https://img.shields.io/badge/Rust-Native%20AppKit%20(objc2)-1f2937?style=flat-square&logo=rust&logoColor=white" alt="Rust + Native AppKit" />
    <img src="https://img.shields.io/badge/Standalone-Single%20App-0f766e?style=flat-square" alt="単体動作" />
    <img src="https://img.shields.io/badge/License-MIT-0f766e?style=flat-square" alt="MIT License" />
  </p>
  <br />
  <img src="assets/demo.gif" width="720" alt="TachyonBar デモ：単一トグルアイコン・1 行フローティングバー・ドラッグ収納" />
</div>

<br />

> [!NOTE]
> **TachyonBar について（100% バイブコーディング）**
>
> TachyonBar は、macOS 26 Tahoe で隠したメニューバーアイコンを、システム設定へ戻らず 1 クリックで呼び出すために作った個人用ツールです。コードは 100% バイブコーディング（AI による実装）で書いています（待機時 RSS 約 32 MB・CPU 0.0%）。長年支持されている既存のメニューバー整理ツールへの敬意を持ちつつ、自分の使い方に合わせて小さく組んでいます。
>
> 単体で完結して動作するため、TachyonBar だけを導入して使えます。ユニットテストに加え、[`specs/`](../../specs/) の [sTLA+](https://github.com/vjeux/stlaplus) 仕様（`BarConsentAndBackup.tla` / `CommonPermissionsAndNetwork.tla`）、[`crates/tachyon-policy`](../../crates/tachyon-policy) の [Verus](https://github.com/verus-lang/verus)（`pdd-kit`）検証、[`scripts/verify_no_telemetry.sh`](../../scripts/verify_no_telemetry.sh) で書き込み前バックアップと境界を確認しています。

---

## スクリーンショット

<div align="center">
  <img src="assets/preview.png" width="720" alt="TachyonBar 1 行フローティングバーから隠した VPN メニューを開く画面" /><br />
  <sub><b>1 行フローティングバー</b>：収納したメニューバー項目をその場でクリック操作でき、上にドラッグすればいつでも復元</sub>
</div>

---

## 主な機能

| 機能 | 内容 |
|---|---|
| macOS 26 ネイティブ切替 | `NSOpenPanel` でユーザーが選択した `group.com.apple.controlcenter.plist` を使い、システム設定と同じ仕組みでアイコンの表示を切り替えます。 |
| 単一トグル & 1 行フローティングバー | メニューバーには 1 つのトグルアイコン（`•••›` / `•••⌄`）だけを置き、クリックすると非表示アプリをまとめたフローティングバーを開きます。 |
| ドラッグでの収納と復元 | メニューバーから `⌘/⌥+下にドラッグ` でフローティングバーへ収納し、バーから上にドラッグして元のメニューバーへ戻せます。 |
| 一括操作 & 新規アプリ自動収納 | 「隠すアプリを選択…」「すべて隠す」「すべて表示」に加え、新しく追加されたメニューバーアプリだけを自動で隠す設定も備えます。 |
| 書き込み前バックアップ & コア項目保護 | 初回書き込みの前に `group.com.apple.controlcenter.plist` を自動でバックアップします。時計・コントロールセンター・TachyonBar 自身は常に表示を維持します。 |
| 自動クローズ & 言語切替 | バーを自動で閉じる時間（オフ / 5 秒 / 10 秒 / 30 秒）と English / 日本語 / System の表示言語をメニューから選べます。 |

---

## インストールとアップデート

### Homebrew でインストール（Apple Silicon・Apple 公証済み）

macOS 26.0 Tahoe 以降に対応しています。以下のコマンドで TachyonBar 単体を導入できます。

```bash
brew tap takyone/tap
brew install --cask tachyon-bar
```

### アップデート方法

GUI メニューまたは CLI から最新の公開版を確認して更新できます。

- GUI メニュー：メニューバーの TachyonBar アイコンを右クリック（またはバー内の `⚙` をクリック）し、「アップデートを確認…」を選びます。ユーザーが操作したタイミングだけ GitHub Releases を参照するオンデマンド方式です。
- CLI：以下のコマンドで更新できます。

```bash
# Homebrew から直接更新
brew upgrade --cask tachyon-bar

# TachyonHub (tyhub) も導入している場合の確認・一括更新
tyhub update --check
tyhub update
```

### ソースからビルド

macOS 26.0 Tahoe 以降、Rust toolchain（`cargo`）、Xcode Command Line Tools が必要です。

```bash
git clone https://github.com/takyone/tachyon-suite.git
cd tachyon-suite
./scripts/bundle.sh bar --install
```

---

## 設定ファイルとバックアップ

| パス | 役割 |
|---|---|
| `~/Library/Application Support/TachyonBar/config.json` | 自動クローズ秒数・新規アプリ自動収納・非表示アプリの記録 |
| `~/Library/Application Support/TachyonBar/controlcenter.bookmark` | `NSOpenPanel` でユーザーが許可した plist への Security-Scoped Bookmark |
| `~/Library/Application Support/TachyonBar/group.com.apple.controlcenter.backup.plist` | 初回変更前に自動作成される Control Center plist のバックアップ |
| `~/.config/tachyon/language.json` | Tachyon Suite 共通の表示言語設定（English / 日本語 / System） |

TachyonBar は単体で動作します。ほかの Tachyon Suite アプリも入れている場合、`~/.config/tachyon/language.json` の表示言語設定だけを共通で利用します。

---

## 操作とジェスチャー

| 操作 | 動作 |
|---|---|
| メニューバーアイコンをクリック | フローティングバーの表示切替 |
| アイコンを右クリック（または `⚙` をクリック） | 設定・一括操作・権限・言語・アップデート確認メニューを開く |
| メニューバーから `⌘/⌥+下にドラッグ` | 対象のメニューバーアイコンをフローティングバーへ収納 |
| フローティングバーから上にドラッグ | 収納したアイコンをメニューバーへ復元 |
| フローティングバー内のアイコンをクリック | 非表示アプリのメニューを開く |

---

## 権限のガイド

各権限の現在の許可状態は右クリックメニューとフローティングバー内のセットアップバナーから確認できます。

| 権限 | 区分 | 用途 | システム設定の場所 |
|---|---|---|---|
| メニューバーアプリ一覧 | 必須 | `NSOpenPanel` での `group.com.apple.controlcenter.plist` の明示的な選択（初回書き込み前に自動バックアップ） | macOS ネイティブのファイル選択パネル |
| アクセシビリティ | ドラッグ・クリック時 | `⌘/⌥+ドラッグ` での収納と復元、非表示アイコンのクリック中継 | プライバシーとセキュリティ → アクセシビリティ |

---

<div align="center">
  <p>
    <a href="../../README.ja.md"><strong>Tachyon Suite</strong></a> の一部 ·
    <a href="../tachyon-hub/README.ja.md">TachyonHub</a> ·
    <a href="../tachyon-notch/README.ja.md">TachyonNotch</a> ·
    <a href="../tachyon-mixer/README.ja.md">TachyonMixer</a> ·
    <a href="../../SECURITY.md">Security</a> ·
    <a href="../../LICENSE">MIT License</a>
  </p>
</div>
