cask "tachyon-hub" do
  version "0.1.0"
  sha256 :no_check

  url "https://github.com/takyone/tachyon-suite/releases/download/v#{version}/TachyonHub-#{version}-arm64.zip"
  name "TachyonHub"
  desc "Local-first macOS launcher, activity switcher, disk/screenshot tool, and Agent-First MCP hub"
  homepage "https://github.com/takyone/tachyon-suite/tree/main/apps/tachyon-hub"

  depends_on macos: :sonoma
  depends_on arch: :arm64

  app "TachyonHub.app"
  binary "#{appdir}/TachyonHub.app/Contents/MacOS/tachyon-hub", target: "tyhub"

  zap trash: [
    "~/Library/Application Support/TachyonHub",
    "~/Library/Caches/dev.takyone.tachyon-hub",
    "~/.config/tachyon-hub",
  ]
end
