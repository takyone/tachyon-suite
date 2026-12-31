cask "tachyon-mixer" do
  version "0.1.0"
  sha256 :no_check

  url "https://github.com/takyone/tachyon-suite/releases/download/v#{version}/TachyonMixer-#{version}-arm64.zip"
  name "TachyonMixer"
  desc "Master and per-app macOS volume mixer powered by Apple's Core Audio Process Tap API"
  homepage "https://github.com/takyone/tachyon-suite/tree/main/apps/tachyon-mixer"

  depends_on macos: :sonoma
  depends_on arch: :arm64

  app "TachyonMixer.app"

  zap trash: [
    "~/Library/Application Support/TachyonMixer",
    "~/Library/Caches/dev.takyone.tachyon-mixer",
  ]
end
