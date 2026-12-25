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
      url "https://github.com/alephgrid/alephgrid/releases/download/v0.5.1/alephgrid-0.5.1-aarch64-apple-darwin.tar.gz"
      sha256 "2d1dc0e6952bc017b05a766d8cfca6253f1a5c7a366f1106f771dfe116a390b7"
    end
    on_intel do
      url "https://github.com/alephgrid/alephgrid/releases/download/v0.5.1/alephgrid-0.5.1-x86_64-apple-darwin.tar.gz"
      sha256 "81fcb350aa46d41bde8bb4b9419888cce3894c582a382e90e9ebedae20822f10"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/alephgrid/alephgrid/releases/download/v0.5.1/alephgrid-0.5.1-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "45b9f31f1756088890de654529d5285ed43f0ff81be4dc7a9fd0c6bb125bf7c2"
    end
    on_intel do
      url "https://github.com/alephgrid/alephgrid/releases/download/v0.5.1/alephgrid-0.5.1-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "75a9d0f40e2cf324c264a2538b13554212246ad3dfaddc71098bfb1ce8852f0b"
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
