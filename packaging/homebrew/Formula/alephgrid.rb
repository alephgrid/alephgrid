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
      url "https://github.com/alephgrid/alephgrid/releases/download/v0.6.0/alephgrid-0.6.0-aarch64-apple-darwin.tar.gz"
      sha256 "afa764bc185519356328063c3ee6f1c7ceca98cd0b99944b63b612cc0eda77b8"
    end
    on_intel do
      url "https://github.com/alephgrid/alephgrid/releases/download/v0.6.0/alephgrid-0.6.0-x86_64-apple-darwin.tar.gz"
      sha256 "44e3dbe26dba1dca9d8c0366bc09f4a12bf83db03741eec3c8bc61ee633decd5"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/alephgrid/alephgrid/releases/download/v0.6.0/alephgrid-0.6.0-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "4bd28cebcfd05530e25b72b70bdb5c9a66e4477de10f4f06cc29fbaf972fb7fc"
    end
    on_intel do
      url "https://github.com/alephgrid/alephgrid/releases/download/v0.6.0/alephgrid-0.6.0-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "bc542e816b175e222ace3947991013ebd6dd02f5c6e090f77b86e4e56d441da9"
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
