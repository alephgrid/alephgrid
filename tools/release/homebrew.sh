#!/usr/bin/env bash
# Write the Homebrew formula of a published release (docs/RELEASING.md, "Homebrew"):
#
#   tools/release/homebrew.sh VERSION SHA256SUMS OUT
#
# SHA256SUMS is the release's checksum file; OUT is the formula to write, normally
# packaging/homebrew/Formula/alephgrid.rb. The formula installs the release's own binaries, so
# it needs the four archives of tools/release/package.sh and no build. Stable versions (X.Y.Z)
# only: everyone who runs `brew upgrade` gets what the tap holds.
set -euo pipefail

usage="usage: tools/release/homebrew.sh VERSION SHA256SUMS OUT"
version=${1:?$usage} sums=${2:?$usage} out=${3:?$usage}
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "not a stable version (X.Y.Z): $version" >&2; exit 1; }
[ -f "$sums" ] || { echo "no checksum file at $sums" >&2; exit 1; }

sum() { # target: the archive's SHA-256, listed exactly once
  local name="alephgrid-$version-$1.tar.gz" found
  found=$(awk -v n="$name" '$2 == n || $2 == "*" n { print $1 }' "$sums")
  [[ $found =~ ^[0-9a-f]{64}$ ]] || { echo "$sums has no single SHA-256 for $name" >&2; exit 1; }
  echo "$found"
}
mac_arm=$(sum aarch64-apple-darwin)
mac_intel=$(sum x86_64-apple-darwin)
linux_arm=$(sum aarch64-unknown-linux-gnu)
linux_intel=$(sum x86_64-unknown-linux-gnu)
base="https://github.com/alephgrid/alephgrid/releases/download/v$version/alephgrid-$version"

mkdir -p "$(dirname "$out")"
cat > "$out" <<RUBY
# Written by tools/release/homebrew.sh in https://github.com/alephgrid/alephgrid. Change it there.
class Alephgrid < Formula
  desc "Spreadsheet for tens of millions of rows, with Excel formulas and SQL"
  homepage "https://alephgrid.dev"
  license "Apache-2.0"

  livecheck do
    url :stable
    strategy :github_latest
  end

  on_macos do
    on_arm do
      url "$base-aarch64-apple-darwin.tar.gz"
      sha256 "$mac_arm"
    end
    on_intel do
      url "$base-x86_64-apple-darwin.tar.gz"
      sha256 "$mac_intel"
    end
  end

  on_linux do
    on_arm do
      url "$base-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "$linux_arm"
    end
    on_intel do
      url "$base-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "$linux_intel"
    end
  end

  # The web client is inside the binary. Homebrew keeps LICENSE, NOTICE and the README itself.
  def install
    bin.install "alephgrid"
    prefix.install "THIRD-PARTY-NOTICES.md"
  end

  def caveats
    <<~EOS
      Alephgrid keeps workbooks in the folder alephgrid-data, inside the folder you start it from.
      To find the same workbooks every time, name one folder:
        alephgrid --data-dir ~/alephgrid-data
    EOS
  end

  test do
    assert_equal "alephgrid #{version}", shell_output("#{bin}/alephgrid --version").strip

    port = free_port
    pid = spawn bin/"alephgrid", "--data-dir", testpath/"data", "--port", port.to_s, "--no-browser"
    begin
      url = "http://127.0.0.1:#{port}"
      config = shell_output("curl -fsS --retry 30 --retry-delay 1 --retry-connrefused #{url}/api/config")
      assert_match "\"version\":\"#{version}\"", config
      assert_match "<html", shell_output("curl -fsS #{url}/")
    ensure
      Process.kill "TERM", pid
      Process.wait pid
    end
  end
end
RUBY
echo "wrote $out for $version"
