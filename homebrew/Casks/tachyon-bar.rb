# frozen_string_literal: true

cask "tachyon-bar" do
  version "0.1.0"
  sha256 :no_check

  url "https://github.com/takyone/tachyon-suite/releases/download/v#{version}/TachyonBar-#{version}-arm64.zip"
  name "TachyonBar"
  desc "Minimal menu bar organizer with a single toggle icon and floating bar"
  homepage "https://github.com/takyone/tachyon-suite/tree/main/apps/tachyon-bar"

  livecheck do
    url "https://github.com/takyone/tachyon-suite"
    regex(/^(?:bar-)?v?(\d+(?:\.\d+)+)$/i)
    strategy :github_releases
  end

  depends_on arch: :arm64
  depends_on macos: ">= :tahoe"

  app "TachyonBar.app"

  uninstall quit: "dev.takyone.tachyon-bar"

  zap trash: [
    "~/Library/Application Support/TachyonBar",
    "~/Library/Caches/dev.takyone.tachyon-bar",
  ]
end
