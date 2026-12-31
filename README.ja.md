<div align="center">
  <h1>Tachyon Suite</h1>
  <p>日々の macOS 作業を軽快に整えるために、純粋な Rust とネイティブ AppKit で作った 4 本の軽量な個人用 macOS ツール群（人にも AI エージェントにも同じ入口を渡すローカルファースト設計）</p>
  <p>
    <a href="README.md">English</a> · <a href="README.ja.md"><strong>日本語</strong></a> · <a href="docs/DEVELOPMENT.ja.md">開発者向けガイド</a> · <a href="SECURITY.md">Security</a> · <a href="docs/CONFIG_PROTOCOL.md">Config Protocol</a>
  </p>
  <p>
    <img src="https://img.shields.io/badge/macOS-14.2%2B%20%7C%20Bar%2026%2B-111827?style=flat-square&logo=apple&logoColor=white" alt="macOS 14.2+ (Bar: macOS 26 Tahoe)" />
    <img src="https://img.shields.io/badge/Rust-Native%20AppKit%20(objc2)-1f2937?style=flat-square&logo=rust&logoColor=white" alt="Rust + Native AppKit" />
    <img src="https://img.shields.io/badge/Size-6.2%20MB%20Combined-0f766e?style=flat-square" alt="4 アプリ合計 6.2 MB" />
    <img src="https://img.shields.io/badge/Zero%20Telemetry-sTLA%2B%20%2F%20Verus%20Verified-0f766e?style=flat-square" alt="sTLA+ と Verus でゼロテレメトリを形式検証済み" />
    <img src="https://img.shields.io/badge/License-MIT-0f766e?style=flat-square" alt="MIT License" />
  </p>
  <br />
  <img src="apps/tachyon-hub/assets/demo.gif" width="760" alt="TachyonHub デモ：統合 Activity 検索、Disk エクスプローラー、オフライン Vision OCR 付きスクリーンショットエディター" />
</div>

<br />

> [!NOTE]
> **このプロジェクトについて（100% バイブコーディング）**
>
> Tachyon Suite は、日々の macOS 作業を自分好みに楽しむために作った 4 本の小さな個人用ツール群です。コードはすべてバイブコーディング（AI による実装）で書いています。各領域には長年愛されている既存アプリや OSS が数多くあり、それらへの敬意を持ちつつ、自分のワークフローに合わせて小さく組んだツールとして公開しています。
>
> 4 アプリすべて合わせてもバイナリ合計 `6.2 MB` と軽く、必要な 1 アプリだけ単体で導入できます。また、利用統計やバックグラウンド通信を行わないゼロテレメトリ設計を、[sTLA+](https://github.com/vjeux/stlaplus)・[Verus](https://github.com/verus-lang/verus) による形式証明とバイナリ検査で毎回検証しています。

---

## 4 つのアプリ

すべて純粋な Rust とネイティブ AppKit（`objc2`）で実装しており、表示言語は 日本語 / English / System を切り替えられます。各アプリは単体で完結して動作し、個別の README と独立したバージョンを持ちます。

| アプリ（単体 README） | 動作環境 | できること |
|---|---|---|
| [TachyonHub](apps/tachyon-hub/README.ja.md)（`tyhub` CLI 付き） | macOS 14.2+ | エージェントファーストのランチャー（`⌘Space`）：アプリ・ブラウザタブ・ウィンドウ・開発サーバー・MCP・クリップボード・オフライン OCR 付き一時スクショ・ディスク容量を 1 か所で扱い、AI エージェントへは `tyhub --mcp` 1 本で安全に共有します。 |
| [TachyonNotch](apps/tachyon-notch/README.ja.md) | macOS 14.2+ | MacBook ノッチ常駐ユーティリティ：再生中メディア操作（任意の TachyonMixer 連携音量付き）、タイマー / ポモドーロ / スリープ防止（閉じたまま稼働・画面消灯）、ドラッグ対応の File Shelf / AirDrop をノッチに収めます。 |
| [TachyonBar](apps/tachyon-bar/README.ja.md) | macOS 26.0+ (Tahoe) | シンプルなメニューバー整理：増えたメニューバーアイコンを単一トグルの裏のフローティングバーへ退避します。初回書き込み前に自動で設定ファイルをバックアップします。 |
| [TachyonMixer](apps/tachyon-mixer/README.ja.md) | macOS 14.2+ | 仮想ドライバ不要のアプリ別音量ミキサー：Apple 標準の Core Audio Process Tap API を使い、マスター音量とアプリ別音量（`0%〜150%`）をメニューバーからすぐ調整します。 |

---

## こんな場面で使えます（実用例）

### 1. 複数の AI エージェントで MCP サーバーを一元管理する（TachyonHub）
Antigravity・Claude・Codex・Gemini などクライアントごとに同じ MCP 設定を複製する必要はありません。ローカルの MCP サーバーや開発サーバーを TachyonHub に 1 度だけ登録すれば、各 AI クライアントからは `tyhub --mcp` を 1 本つなぐだけで共有できます。
- クライアント別のアクセス制御（明示 Deny 優先の ACL）により、「このクライアントには読み取り系ツールだけ許可する」といった使い分けが可能です。
- API キーは macOS Keychain で保管し、ツール出力に含まれる秘密値は自動でマスクします。ブラウザのシークレットウィンドウはエージェントから秘匿できます。
- 既存の `2024-11-05`〜`2025-11-25` MCP サーバーを最新の `2026-07-28` クライアントへ橋渡しでき、通常のローカル HTTP サービスやスクリプトも仮想 MCP ツールとして公開できます。

### 2. アプリ・ブラウザタブ・ローカル開発サーバーを `⌘Space` だけで行き来する（TachyonHub）
- `⌘Space` で `Services`（開発サーバー・MCP・Cron）、`Context`（ブラウザタブ・ウィンドウ・外部プロバイダー）、`System`（ディスク・プロセス・設定）を日本語含め横断検索できます。
- 開発サーバーの起動・停止、ログ確認、`localhost` への疎通テストもランチャーからそのまま行えます。

### 3. スクショをデスクトップに散らかさず、必要な文字だけ拾う（TachyonHub Shots & クリップボード）
- `⌘⇧5` で撮ったスクショはデスクトップに貯めず一時保管（自動期限切れ）され、`⌘⇧V` のポップアップからクリップボード履歴と素早く行き来できます。
- オフラインの Apple Vision OCR で画像内の必要な箇所だけハイライトして部分コピーしたり、注釈・黒塗りをして共有したり、確認後に不要ならキーボードだけで即座に破棄できます。

### 4. 空き容量が減ったときに重いフォルダーをすぐ見つける（TachyonHub Disk）
- 並列 `getattrlistbulk(2)` による高速スキャンで、キャッシュや大きいフォルダーを数秒で可視化します。中身を確認して安全なゴミ箱移動までそのまま行えます。

### 5. AI エージェントを裏で動かしたまま MacBook を閉じる・ポモドーロを回す（TachyonNotch）
- ノッチから メディア・ツール（タイマー / ポモドーロ / スリープ防止）・シェルフ をすぐ切り替えられます。
- スリープ防止で「閉じたまま稼働 (AC)」と「画面を消す」を使えば、長時間ビルドや AI エージェントを走らせたまま MacBook を閉じられます（バッテリー残量 `20%` 未満での自動停止付き）。
- ファイルをノッチ上へドラッグすると、別スペースへ移動する間の一時置き場や AirDrop 送信台として使えます。

### 6. 増えすぎたメニューバーと会議中の音量を整える（TachyonBar & TachyonMixer）
- TachyonBar は普段見ないアイコンを 1 ボタンの裏へ隠し、必要なときだけすりガラスのフローティングバーで一覧表示します。
- TachyonMixer は仮想オーディオドライバを入れずに、「通話アプリは 100% のまま、ブラウザと音楽アプリだけ 25% に下げる」といった調整をメニューバーからすぐ行えます。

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

## インストールとアップデート（Homebrew）

4 アプリすべて Apple Developer ID 署名・Apple 公証済みで、Apple Silicon Mac 向けの独立した Homebrew Cask として配布しています。欲しい 1 アプリだけでも、4 本まとめてでも導入できます。

```bash
brew tap takyone/tap

# 必要な 1 アプリだけ入れる例
brew install --cask tachyon-hub
# brew install --cask tachyon-notch
# brew install --cask tachyon-bar
# brew install --cask tachyon-mixer

# 4 本まとめて入れる場合
brew install --cask tachyon-hub tachyon-notch tachyon-bar tachyon-mixer
```

`tachyon-hub` を入れると `tyhub` CLI も自動でリンクされます。

```bash
tyhub ping                      # TachyonHub デーモンの疎通確認
tyhub search "clock"            # Services / Context / System を横断検索
tyhub update --check --app all  # 明示的に GitHub Releases の最新版を確認
tyhub update --app hub          # Homebrew 経由でアップデート
# AI エージェントの MCP stdio 設定: command "tyhub", args ["--mcp"]
```

- 明示アップデートのみ：各アプリのメニューにある「アップデートを確認…」または `tyhub update` を実行したときだけ GitHub Releases を確認します。起動時やバックグラウンドでの自動通信は行いません。
- 設定ファイルでのカスタマイズ：`~/.config/tachyon-hub/{services.d,providers,policies.d}` に JSON ファイルを置くだけで、サービス定義やエージェント権限ルールを宣言的に管理できます。詳細は [`docs/CONFIG_PROTOCOL.md`](docs/CONFIG_PROTOCOL.md) を参照してください。

※ `tachyon-bar` は macOS 26 Tahoe 以降、`tachyon-hub` / `tachyon-notch` / `tachyon-mixer` は macOS 14.2 Sonoma 以降に対応しています。

---

## ゼロテレメトリをどう保証しているか

「通信しません」と口で書くだけでなく、変更のたびに次の 3 層で自動検証しています。

1. 状態遷移モデルによる検証（sTLA+・7 仕様）
   [`specs/`](specs/) のモデル検査で、`NoImplicitUpdateCheck`（明示操作以外でアップデート確認しない）を網羅検証しています。あわせて `NoIncognitoLeak`（シークレットウィンドウをエージェントへ渡さない）などの不変条件も確認しています。
2. 純粋な Rust ポリシーの機械証明（Verus・44 証明）
   依存ゼロ・`#![forbid(unsafe_code)]` の [`crates/tachyon-policy`](crates/tachyon-policy) に 44 件の機械証明（`admit()` / `assume()` 0 件）を備えています。ループバック限定通信、アップデート確認 URL 固定、IAM の明示 Deny 優先、音量や境界の安全性を証明しています。
3. 依存関係とコンパイル済みバイナリの検査
   [`scripts/verify_no_telemetry.sh`](scripts/verify_no_telemetry.sh) で `Cargo.lock` に HTTP/TLS クレートが含まれないことを確認します。さらにビルド後の Mach-O バイナリを `otool -L` と `nm -u` で解析し、`CFNetwork`・`NSURLSession`・`libcurl`・`Network.framework` が未リンクであることを保証します。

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

## 開発者向けドキュメント

ソースからのビルド、ワークスペース構成、ローカル Git フックでの sTLA+ / Verus 検証、アプリ別リリース手順は開発者向けドキュメントにまとめています。

- [開発者・コントリビューター向けガイド](docs/DEVELOPMENT.ja.md)（[English](docs/DEVELOPMENT.md)）：ビルド手順・ワークスペース構成・Shift-Left 形式検証・リリース自動化
- [Verification Plan](docs/VERIFICATION_PLAN.md)・[Security Policy](SECURITY.md)：形式検証マトリクスとセキュリティ境界の詳細
- [Config Protocol](docs/CONFIG_PROTOCOL.md)・[Provider Protocol](docs/PROVIDER_PROTOCOL.md)：`services.d/`・`providers/`・`policies.d/` の JSON スキーマ仕様

## License

MIT ライセンスで公開しています（[`LICENSE`](LICENSE)）。Tachyon Suite は独立した個人オープンソースプロジェクトです。
