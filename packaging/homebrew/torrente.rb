# Homebrew formula for the tap NUXX-G/homebrew-torrente (generated for each release by
# scripts/package-manifests.js; @...@ fields are filled from the signed SHA256SUMS).
class Torrente < Formula
  desc "Private BitTorrent client: I2P first, the normal network when you choose"
  homepage "https://github.com/NUXX-G/torrente"
  license "MIT"

  # One universal archive serves both Mac architectures.
  on_macos do
    on_arm do
      url "https://github.com/NUXX-G/torrente/releases/download/v@VERSION@/torrente-@VERSION@-macos-universal.tar.gz"
      sha256 "@SHA_MACOS@"
    end
    on_intel do
      url "https://github.com/NUXX-G/torrente/releases/download/v@VERSION@/torrente-@VERSION@-macos-universal.tar.gz"
      sha256 "@SHA_MACOS@"
    end
  end

  on_linux do
    on_intel do
      url "https://github.com/NUXX-G/torrente/releases/download/v@VERSION@/torrente-@VERSION@-x86_64-linux.tar.gz"
      sha256 "@SHA_LINUX_X86_64@"
    end
    on_arm do
      url "https://github.com/NUXX-G/torrente/releases/download/v@VERSION@/torrente-@VERSION@-aarch64-linux.tar.gz"
      sha256 "@SHA_LINUX_AARCH64@"
    end
  end

  def install
    bin.install "torrente"
    # The bundled I2P router: torrente looks for it in ../libexec/torrente.
    (libexec/"torrente").install "i2pd", "certificates", "i2pd-LICENSE.txt"
    doc.install "README.md", "README.es.md", "THIRD-PARTY.md"
  end

  def caveats
    <<~EOS
      Run `torrente` to start: a short assistant sets everything up.
      `torrente doctor` checks the router, folders and permissions.
      Update with `brew upgrade torrente`.
    EOS
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/torrente --version")
  end
end
