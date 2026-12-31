# frozen_string_literal: true

cask "tachyon-mixer" do
  version "0.1.0"
  sha256 :no_check

  url "https://github.com/takyone/tachyon-suite/releases/download/v#{version}/TachyonMixer-#{version}-arm64.zip"
  name "TachyonMixer"
  desc "Master and per-app volume mixer powered by Core Audio Process Tap"
  homepage "https://github.com/takyone/tachyon-suite/tree/main/apps/tachyon-mixer"

  livecheck do
    url "https://github.com/takyone/tachyon-suite"
    regex(/^(?:mixer-)?v?(\d+(?:\.\d+)+)$/i)
    strategy :github_releases
  end

  depends_on arch: :arm64
  depends_on macos: ">= :sonoma"

  app "TachyonMixer.app"

  uninstall quit: "dev.takyone.tachyon-mixer"

  zap trash: [
    "~/Library/Application Support/TachyonMixer",
    "~/Library/Caches/dev.takyone.tachyon-mixer",
  ]
end
