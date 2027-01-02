<div align="center">
  <h1>Tachyon Suite</h1>
  <p>日々の macOS 作業とローカル AI エージェント連携を軽快に整えるために、純粋な Rust とネイティブ AppKit で作った 4 本の常駐ツール群（ゼロテレメトリ設計）</p>
  <p>
    <a href="README.md">English</a> · <a href="README.ja.md"><strong>日本語</strong></a> · <a href="docs/DEVELOPMENT.ja.md">開発者向けガイド</a> · <a href="SECURITY.md">Security</a> · <a href="docs/CONFIG_PROTOCOL.md">Config Protocol</a> · <a href="https://zenn.dev/takyone">Zenn</a> · <a href="https://bsky.app/profile/takyone.bsky.social">Bluesky</a> · <a href="https://github.com/sponsors/takyone">Sponsor</a>
  </p>
  <p>
    <img src="https://img.shields.io/badge/macOS-14.2%2B%20%7C%20Bar%2026%2B-111827?style=flat-square&logo=apple&logoColor=white" alt="macOS 14.2+ (Bar: macOS 26 Tahoe)" />
    <img src="https://img.shields.io/badge/Rust-Native%20AppKit%20(objc2)-1f2937?style=flat-square&logo=rust&logoColor=white" alt="Rust + Native AppKit" />
    <img src="https://img.shields.io/badge/Size-6.2%20MB%20Combined-0f766e?style=flat-square" alt="4 アプリ合計 6.2 MB" />
    <img src="https://img.shields.io/badge/Zero%20Telemetry-sTLA%2B%20%2F%20Verus%20Verified-0f766e?style=flat-square" alt="sTLA+ と Verus でゼロテレメトリを形式検証済み" />
    <a href="https://github.com/sponsors/takyone"><img src="https://img.shields.io/badge/Sponsor-GitHub%20Sponsors-ea4aaa?style=flat-square&logo=githubsponsors&logoColor=white" alt="GitHub Sponsors" /></a>
    <img src="https://img.shields.io/badge/License-MIT-0f766e?style=flat-square" alt="MIT License" />
  </p>
  <br />
  <img src="docs/assets/tachyon-suite-overview-ja.png" width="840" alt="Tachyon Suite の 4 アプリ一覧：TachyonHub、TachyonNotch、TachyonBar、TachyonMixer" />
</div>

<br />

> [!NOTE]
> **このプロジェクトについて（100% バイブコーディング）**
>
> Tachyon Suite は、日々の macOS 作業を自分好みに楽しむために作った 4 本の小さな個人用ツール群です。コードはすべてバイブコーディング（AI による実装）で書いています。各領域には長年愛されている既存アプリや OSS が数多くあり、それらへの敬意を持ちつつ、自分のワークフローに合わせて小さく組んだツールとして公開しています。
>
> 4 アプリすべて合わせてもバイナリ合計 `6.2 MB` と軽く、必要な 1 アプリだけ単体で導入できます。また、利用統計やバックグラウンド通信を行わないゼロテレメトリ設計を、[sTLA+](https://github.com/vjeux/stlaplus)・[Verus](https://github.com/verus-lang/verus) による形式検証とバイナリ検査で毎回確認しています。

---

## 4 つのアプリ

すべて純粋な Rust とネイティブ AppKit（`objc2`）で実装しており、表示言語は 日本語 / English / System を切り替えられます。各アプリは単体で完結して動作し、個別の README と独立したバージョンを持ちます。

| アプリ（単体 README） | 動作環境 | できること |
|---|---|---|
| [TachyonHub](apps/tachyon-hub/README.ja.md)（`tyhub` CLI 付き） | macOS 14.2+ | ランチャー（`⌥Space`）兼ローカル MCP ハブ：アプリ・ブラウザタブ横断検索、タスク監視と強制終了（`⌃⇧⎋`）、ディスク容量整理、クリップボード履歴、ウィンドウ整列、一時スクショと OCR、AI エージェント向け `tyhub --mcp` を 1 本にまとめます。 |
| [TachyonNotch](apps/tachyon-notch/README.ja.md) | macOS 14.2+ | MacBook ノッチ常駐ツール：AC 接続時の閉じたまま稼働や画面オフ、タイマー / ポモドーロ、再生中メディア操作（任意の TachyonMixer 連携音量付き）、ドラッグ対応の File Shelf / AirDrop をノッチに収めます。 |
| [TachyonBar](apps/tachyon-bar/README.ja.md) | macOS 26.0+ (Tahoe) | メニューバー整理：隠したメニューバーアイコンを単一トグルの裏の 1 行フローティングバーからすぐ呼び出せます。初回書き込み前に自動で設定ファイルをバックアップします。 |
| [TachyonMixer](apps/tachyon-mixer/README.ja.md) | macOS 14.2+ | 仮想ドライバ不要のアプリ別音量ミキサー：Apple 標準の Core Audio Process Tap API を使い、マスター音量とアプリ別音量（`0%〜150%`）をメニューバーからすぐ調整します。 |

---

## 日々の実用シーン

- 横断検索・重いプロセスの終了・容量整理を 1 つの窓口で行う（TachyonHub）：`⌥Space` で開いているアプリやブラウザタブへすぐ移動できます。動作が重いときは `⌃⇧⎋` から CPU やメモリを食うプロセスを安全に終了し、`Disk` タブでビルドキャッシュを整理できます。
- 複数 AI エージェントのローカル MCP を集約する（TachyonHub）：各クライアントに `tyhub --mcp` だけを登録して下流 MCP を共有できます。5 サーバー・40 ツール実測では `lazy` モードにより初期 `tools/list` を 91.7% 削減（推定 4,395 → 364 トークン）できます。3 クライアント同時起動時の下流 RSS も 66.7% 削減されます。詳細は [TachyonHub README](apps/tachyon-hub/README.ja.md#ローカル-mcp-ゲートウェイ) を参照してください。
- AI エージェントやビルドを止めずに離席する（TachyonNotch）：ノッチから公開 IOKit API だけで「閉じたまま稼働 (AC)」や「画面オフ」を切り替えられます。バッテリー残量 20% 以下での自動停止も備えています。
- macOS 26 で隠したメニューバー項目を 1 クリックで開く（TachyonBar）：システム設定を開き直さずに、1 行のフローティングバーから VPN や常駐アプリのメニューを呼び出せます。
- 通話の音量を保ったまま裏のブラウザだけ下げる（TachyonMixer）：仮想オーディオドライバを入れず、会議通話アプリは OS 標準経路のままにして裏のブラウザや音楽だけを 45% へ下げられます。

---

## デモ動画

### TachyonHub（ランチャー・タスク管理・容量整理 & ローカル MCP ゲートウェイ）

<table>
  <tr>
    <td align="center" width="50%">
      <img src="apps/tachyon-hub/assets/demo.gif" alt="TachyonHub ランチャー・プロセス管理・ディスク整理デモ" /><br />
      <sub><b>TachyonHub（<code>⌥Space</code> / <code>⌃⇧⎋</code>）</b>：タブ横断検索・プロセス強制終了・ディスク整理・一時スクショ</sub>
    </td>
    <td align="center" width="50%">
      <img src="apps/tachyon-hub/assets/demo-mcp.gif" alt="TachyonHub ローカル MCP ゲートウェイデモ" /><br />
      <sub><b>ローカル MCP ゲートウェイ（<code>tyhub --mcp</code>）</b>：複数エージェント集約・lazy 読み込み・ACL 制御</sub>
    </td>
  </tr>
</table>

### TachyonNotch・TachyonBar・TachyonMixer

<table>
  <tr>
    <td align="center" width="33%">
      <img src="apps/tachyon-notch/assets/demo.gif" alt="TachyonNotch デモ" /><br />
      <sub><b>TachyonNotch</b>：閉じたまま稼働 (AC)・画面オフ・再生操作・AirDrop 棚</sub>
    </td>
    <td align="center" width="33%">
      <img src="apps/tachyon-bar/assets/demo.gif" alt="TachyonBar デモ" /><br />
      <sub><b>TachyonBar</b>（macOS 26+）：単一トグル＆1 行フローティングバー</sub>
    </td>
    <td align="center" width="33%">
      <img src="apps/tachyon-mixer/assets/demo.gif" alt="TachyonMixer デモ" /><br />
      <sub><b>TachyonMixer</b>：仮想ドライバ不要のアプリ別音量調整</sub>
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
tyhub procs --limit 10          # CPU・メモリ上位プロセスを表示
tyhub disk diagnose             # 回収可能なビルドキャッシュを診断
tyhub update --check --app all  # 明示的に GitHub Releases の最新版を確認
# AI エージェントの MCP stdio 設定: command "tyhub", args ["--mcp"]
```

- 明示アップデートのみ：各アプリのメニューにある「アップデートを確認…」または `tyhub update` を実行したときだけ GitHub Releases を確認します。起動時やバックグラウンドでの自動通信は行いません。
- 設定ファイルでのカスタマイズ：`~/.config/tachyon-hub/{services.d,providers,policies.d}` に JSON ファイルを置くだけで、サービス定義やエージェント権限ルールを宣言的に管理できます。詳細は [`docs/CONFIG_PROTOCOL.md`](docs/CONFIG_PROTOCOL.md) を参照してください。

※ `tachyon-bar` は macOS 26 Tahoe 以降、`tachyon-hub` / `tachyon-notch` / `tachyon-mixer` は macOS 14.2 Sonoma 以降に対応しています。

---

## ゼロテレメトリをどう検証しているか

「通信しません」と書くだけでなく、変更のたびに次の 4 点で境界を自動検査しています。

1. 状態遷移モデルによる検証（sTLA+・7 仕様）
   [`specs/`](specs/) のモデル検査で、`NoImplicitUpdateCheck`（明示操作以外でアップデート確認しない）を網羅検証しています。あわせて `NoIncognitoLeak`（シークレットウィンドウをエージェントへ渡さない）などの不変条件も確認しています。
2. 純粋な Rust ポリシーの機械証明（Verus・54 証明）
   依存ゼロ・`#![forbid(unsafe_code)]` の [`crates/tachyon-policy`](crates/tachyon-policy) に 54 件の機械証明（`admit()` / `assume()` 0 件）を備えています。ループバック限定通信、アップデート確認 URL 固定、Stable / Beta チャネル分離、IAM の明示 Deny 優先、音量や境界の安全性を証明しています。
3. 依存関係とコンパイル済みバイナリの検査
   [`scripts/verify_no_telemetry.sh`](scripts/verify_no_telemetry.sh) で `Cargo.lock` に HTTP/TLS クレートが含まれないことを確認します。さらにビルド後の Mach-O バイナリを `otool -L` と `nm -u` で解析し、`CFNetwork`・`NSURLSession`・`libcurl`・`Network.framework` が未リンクであることを確認しています。
4. 例外通信の明示
   外部へ通信するのは、ユーザー操作による手動アップデート確認、既定オフのローカル埋め込み（ループバック限定）、および `TachyonNotch` の通常再生中ジャケット取得（シークレットウィンドウ時は無効）のみです。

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

## 解説記事・開発者向けドキュメント

- 日本語解説シリーズ（[Zenn @takyone](https://zenn.dev/takyone)）：各アプリの使い方や実測ベンチマーク、設計の割り切りを 5 回に分けて順次公開しています。
- [開発者・コントリビューター向けガイド](docs/DEVELOPMENT.ja.md)（[English](docs/DEVELOPMENT.md)）：ビルド手順・ワークスペース構成・Shift-Left 形式検証・リリース自動化
- [Verification Plan](docs/VERIFICATION_PLAN.md)・[Security Policy](SECURITY.md)：形式検証マトリクスとセキュリティ境界の詳細
- [Config Protocol](docs/CONFIG_PROTOCOL.md)・[Provider Protocol](docs/PROVIDER_PROTOCOL.md)：`services.d/`・`providers/`・`policies.d/` の JSON スキーマ仕様

## 応援・スポンサー

4 アプリすべて MIT ライセンスで無償公開しており、アプリ内の機能制限や支援ダイアログは設けていません。もし日々の macOS 作業が少し快適になったら、[GitHub Sponsors](https://github.com/sponsors/takyone) から任意で応援いただけると、Apple Developer Program の維持費や開発継続の励みになります。

## License

MIT ライセンスで公開しています（[`LICENSE`](LICENSE)）。Tachyon Suite は独立した個人オープンソースプロジェクトです。
