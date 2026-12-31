cask "tachyon-notch" do
  version "0.1.0"
  sha256 :no_check

  url "https://github.com/takyone/tachyon-suite/releases/download/v#{version}/TachyonNotch-#{version}-arm64.zip"
  name "TachyonNotch"
  desc "Compact macOS Dynamic Notch utility for Now Playing, companion volume, Keep Awake, and File Shelf"
  homepage "https://github.com/takyone/tachyon-suite/tree/main/apps/tachyon-notch"

  depends_on macos: :sonoma
  depends_on arch: :arm64

  app "TachyonNotch.app"

  zap trash: [
    "~/Library/Application Support/TachyonNotch",
    "~/Library/Caches/dev.takyone.tachyon-notch",
  ]
end
