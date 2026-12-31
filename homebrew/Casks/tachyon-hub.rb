# frozen_string_literal: true

cask "tachyon-hub" do
  version "0.1.0"
  sha256 :no_check

  url "https://github.com/takyone/tachyon-suite/releases/download/v#{version}/TachyonHub-#{version}-arm64.zip"
  name "TachyonHub"
  desc "Local-first launcher, disk/screenshot tool, and Agent-First MCP hub"
  homepage "https://github.com/takyone/tachyon-suite/tree/main/apps/tachyon-hub"

  livecheck do
    url "https://github.com/takyone/tachyon-suite"
    regex(/^(?:hub-)?v?(\d+(?:\.\d+)+)$/i)
    strategy :github_releases
  end

  depends_on arch: :arm64
  depends_on macos: ">= :sonoma"

  app "TachyonHub.app"
  binary "#{appdir}/TachyonHub.app/Contents/MacOS/tachyon-hub", target: "tyhub"

  uninstall quit: "dev.takyone.tachyon-hub"

  zap trash: [
    "~/.config/tachyon-hub",
    "~/Library/Application Support/TachyonHub",
    "~/Library/Caches/dev.takyone.tachyon-hub",
  ]
end
