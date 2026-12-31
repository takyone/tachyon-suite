# frozen_string_literal: true

cask "tachyon-notch" do
  version "0.1.0"
  sha256 :no_check

  url "https://github.com/takyone/tachyon-suite/releases/download/v#{version}/TachyonNotch-#{version}-arm64.zip"
  name "TachyonNotch"
  desc "Dynamic Notch utility for Now Playing, Keep Awake, timers, and File Shelf"
  homepage "https://github.com/takyone/tachyon-suite/tree/main/apps/tachyon-notch"

  livecheck do
    url "https://github.com/takyone/tachyon-suite"
    regex(/^(?:notch-)?v?(\d+(?:\.\d+)+)$/i)
    strategy :github_releases
  end

  depends_on arch: :arm64
  depends_on macos: ">= :sonoma"

  app "TachyonNotch.app"

  uninstall quit: "dev.takyone.tachyon-notch"

  zap trash: [
    "~/Library/Application Support/TachyonNotch",
    "~/Library/Caches/dev.takyone.tachyon-notch",
  ]
end
