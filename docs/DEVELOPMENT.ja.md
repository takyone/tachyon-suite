# 開発者・コントリビューター向けガイド

<p>
  <a href="DEVELOPMENT.md">English</a> · <a href="DEVELOPMENT.ja.md"><strong>日本語</strong></a> · <a href="../README.ja.md">README へ戻る</a> · <a href="VERIFICATION_PLAN.md">Verification Plan</a> · <a href="E2E_TESTING.md">E2E Testing</a> · <a href="CONFIG_PROTOCOL.md">Config Protocol</a> · <a href="RELEASE_SETUP.md">Release Setup</a>
</p>

このドキュメントではソースからのビルド手順、ワークスペース構成、Shift-Left 形式検証（sTLA+ / Verus）、ゼロテレメトリの静的・バイナリ検査、日本語 Lint、アプリ別リリース自動化をまとめています。

---

## 動作要件

- macOS 14.2 Sonoma 以降（`TachyonBar` は macOS 26 Tahoe 以降）
- Rust stable toolchain（`cargo` / `rustup`）
- Xcode Command Line Tools（`xcode-select --install`）

---

## ソースからのローカルビルド＆インストール

```bash
git clone https://github.com/takyone/tachyon-suite.git
cd tachyon-suite

# 全ワークスペースのユニットテストを実行（警告はエラー扱い）
RUSTFLAGS="-D warnings" cargo test --workspace --locked

# 1 アプリだけビルド・ローカル署名・インストール（hub | notch | bar | mixer）
./scripts/bundle.sh hub --install

# 4 アプリすべてを /Applications/ へ配置し ~/.local/bin/tyhub をリンク
./scripts/bundle.sh all --install
```

---

## ワークスペース構成

```text
tachyon-suite/
├── crates/
│   ├── tachyon-policy/   # std のみ・#![forbid(unsafe_code)]・Verus/PDD 形式証明（44 件）
│   ├── tachyon-core/     # 0600 アトミック保存・TCC 権限・明示アップデート・IPC 契約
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
├── tools/
│   ├── ja-lint/          # textlint + preset-ai-writing + prh の独立設定
│   └── e2e/              # macOS ビジュアル E2E テストスイート（e2e + @e2e-dev/desktop）
├── scripts/              # bundle.sh・release.sh・run-e2e.sh・verify_no_telemetry.sh・lint-ja.sh
└── .githooks/            # Shift-Left pre-commit / pre-push ローカル CI ゲート
```

---

## ゼロテレメトリ形式検証・Shift-Left ローカル CI

100% バイブコーディングで開発を進める上でもゼロテレメトリと安全境界を機械的に担保するため、5 層の検証をローカル Git フックと CI に組み込んでいます。

| レイヤー | ツール | 証明・検査対象 | 実行タイミング |
|---|---|---|---|
| 1. 状態遷移モデル | sTLA+（`stla tlc`・Java 不要） | [`specs/`](../specs/) の 7 本の `.tla` 仕様（`NoImplicitUpdateCheck`・`NoIncognitoLeak`・TCC 同意・Gateway IAM・Notch スリープ防止・Bar 書き込み前バックアップ・Mixer Tap） | `pre-commit`（変更仕様）、`pre-push`・CI で全 7 本 |
| 2. 純粋 Rust 証明 | PDD Kit / Verus（`verus --crate-type=lib`） | [`crates/tachyon-policy`](../crates/tachyon-policy)（`#![forbid(unsafe_code)]`・依存ゼロ）の 44 件の機械証明（`admit()` / `assume()` 0 件。ループバック限定通信、明示アップデート確認、IAM Deny 優先、タスク単調性、境界クランプ、音量ガード） | `crates/tachyon-policy` 変更時の `pre-commit`、`pre-push`・CI |
| 3. 高速ユニットテスト | `cargo test --workspace --locked` | URL / ヘッダー検証、秘密値マスク、`0600` アトミック保存、drop-in 設定読み込み、i18n、各アプリの統合テスト | `pre-commit`（`tachyon-policy`・1 秒未満）、`pre-push`・CI で全体 |
| 4. ゼロテレメトリ静的＆バイナリ検査 | [`scripts/verify_no_telemetry.sh`](../scripts/verify_no_telemetry.sh) | `Cargo.lock` の HTTP/TLS クレート不使用、ソースのテレメトリ URL・`UdpSocket` 不使用、`TcpStream` / `curl` 範囲限定、Mach-O の `otool -L` / `nm -u` による `CFNetwork` / `NSURLSession` / `libcurl` / `Network.framework` 未リンク確認 | 毎回 `pre-commit`・`pre-push`・CI・リリースビルド |
| 5. 日本語ドキュメント＆UI 検査 | [`scripts/lint-ja.sh`](../scripts/lint-ja.sh) | `textlint`（`preset-ja-technical-writing` + `@textlint-ja/preset-ai-writing` + `prh`）、UI 文言用語検査、`yomiyasu` 連携 | ローカル実行・CI（`ubuntu-latest`） |

### ローカル検証環境のセットアップ

```bash
# .githooks/pre-commit と .githooks/pre-push を有効化
./scripts/install-hooks.sh

# sTLA+（Java 不要）と Verus の導入状況確認・インストール
./scripts/bootstrap-verify-tools.sh

# 静的＆バイナリのゼロテレメトリ検査を手動実行
./scripts/verify_no_telemetry.sh --workspace --require-binary

# 日本語ドキュメント・UI 用語の自動チェック
STRICT_YOMIYASU=1 ./scripts/lint-ja.sh
```

脅威モデルと検証マトリクスの詳細は [`docs/VERIFICATION_PLAN.md`](VERIFICATION_PLAN.md) と [`SECURITY.md`](../SECURITY.md) を参照してください。

---

## 宣言的な設定ディレクトリ（dotfiles 運用）

`TachyonHub` は `~/.config/tachyon-hub/` 配下の JSON ファイルを読み込みます。GUI の保存操作で `services.d/` の設定ファイルが上書きされることはありません。

- `~/.config/tachyon-hub/services.d/*.json`：ローカルサーバー・MCP・Cron・One-shot 定義（[`schemas/service.schema.json`](../schemas/service.schema.json)）
- `~/.config/tachyon-hub/providers/*.json`：外部アプリ・エージェントの Activity スナップショット（[`schemas/provider.schema.json`](../schemas/provider.schema.json)）
- `~/.config/tachyon-hub/policies.d/*.json`：ゲートウェイ IAM ACL の追加ルール（複数ファイル間で Deny 優先のフェイルクローズ統合）
- `~/.config/tachyon/language.json`：4 アプリ共通の表示言語設定（`system` / `en` / `ja`）

```bash
tyhub config init
tyhub config validate
```

プロトコル仕様は [`docs/CONFIG_PROTOCOL.md`](CONFIG_PROTOCOL.md) と [`docs/PROVIDER_PROTOCOL.md`](PROVIDER_PROTOCOL.md) を参照してください。

---

## アプリ別独立リリースと Apple 公証

各アプリクレート（`apps/tachyon-{hub,notch,bar,mixer}/Cargo.toml`）は独立したバージョンとリリースタグ（`hub-v*` / `notch-v*` / `bar-v*` / `mixer-v*`）を持ちます。4 アプリ同時リリース時は `v*` タグを使います。

```bash
# アプリ単体のリリース例（TachyonBar 0.1.1 のみ）
./scripts/release.sh --app bar --bump 0.1.1 --notes
git add apps/tachyon-bar/Cargo.toml Cargo.lock homebrew/Casks/tachyon-bar.rb CHANGELOG.md docs/release-drafts/
git commit -m "release(bar): bar-v0.1.1"
./scripts/release.sh --app bar --tag --push

# 4 アプリ一括リリース
./scripts/release.sh --app all --bump 0.2.0 --notes
```

タグを push すると [`.github/workflows/release.yml`](../.github/workflows/release.yml) が起動します。形式検証・arm64 ビルド・署名・Apple 公証・ステープル検証を経て、GitHub Release の公開と `takyone/homebrew-tap` の Cask 更新まで自動で行われます。証明書や Secret の設定手順は [`docs/RELEASE_SETUP.md`](RELEASE_SETUP.md) を参照してください。

---

## ベータ版チャンネルと macOS ビジュアル E2E 検証

プレリリース（`*-beta.*`）は安定版 Cask を変更せず、専用の `tachyon-<app>@beta` Cask と GitHub Pre-release として公開されます。ローカルの Mac で `tyhub update --app <app> --channel beta` を実行して導入したあと、[`tools/e2e/`](../tools/e2e/) の macOS ビジュアル E2E テストで画面表示と操作を検証できます。

```bash
# ベータ版チャンネルの公証済みビルドをローカル Mac に導入
tyhub update --app hub --channel beta

# 事前確認（TypeScript 型検査・ゼロテレメトリ設定・e2e doctor・テスト一覧）
./scripts/run-e2e.sh --check

# /Applications/Tachyon*.app に対してビジュアル E2E テストを実行
./scripts/run-e2e.sh --app all
```

`tools/e2e/` は Rust ワークスペース（`Cargo.toml` / `Cargo.lock`）から完全に分離しています。設定ファイルの `telemetry: false` と環境変数 `E2E_TELEMETRY_DISABLED=1 DO_NOT_TRACK=1` でテレメトリを無効化しており、標準構成では有料 API キーも不要です。macOS 権限設定やスナップショット更新（`--update-snapshots`）、任意の ACP エージェント連携は [`docs/E2E_TESTING.md`](E2E_TESTING.md) を参照してください。
