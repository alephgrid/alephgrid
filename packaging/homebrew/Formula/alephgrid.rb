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
      url "https://github.com/alephgrid/alephgrid/releases/download/v0.7.0/alephgrid-0.7.0-aarch64-apple-darwin.tar.gz"
      sha256 "5c6400f8f3167f4b4bc5785b7d45184ecc1627a31c9ec7980b659ace83c1b004"
    end
    on_intel do
      url "https://github.com/alephgrid/alephgrid/releases/download/v0.7.0/alephgrid-0.7.0-x86_64-apple-darwin.tar.gz"
      sha256 "d5a837470a5065182b45876be6de0680271c79281e53ba3fc919a5edc592f5ad"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/alephgrid/alephgrid/releases/download/v0.7.0/alephgrid-0.7.0-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "fdf82b42dd84352ce96698b6a42c860f8b594104a51b3264cb0f41855af587c1"
    end
    on_intel do
      url "https://github.com/alephgrid/alephgrid/releases/download/v0.7.0/alephgrid-0.7.0-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "13f7ff4bde0c18bcd99fc3c30470587780637b3b3eb9b08843b847d43c5b9d9b"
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
