cask "tachyon-bar" do
  version "0.1.0"
  sha256 :no_check

  url "https://github.com/takyone/tachyon-suite/releases/download/v#{version}/TachyonBar-#{version}-arm64.zip"
  name "TachyonBar"
  desc "Minimal macOS menu bar organizer with a single toggle icon and frosted floating bar"
  homepage "https://github.com/takyone/tachyon-suite/tree/main/apps/tachyon-bar"

  depends_on macos: :tahoe
  depends_on arch: :arm64

  app "TachyonBar.app"

  zap trash: [
    "~/Library/Application Support/TachyonBar",
    "~/Library/Caches/dev.takyone.tachyon-bar",
  ]
end
