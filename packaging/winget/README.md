# The winget package

`manifests/` holds three files that describe Alephgrid for winget, the package manager of Windows. They
install the release's own zip. Nothing here is published by itself: `winget install` finds Alephgrid
only after the files are in Microsoft's repository
[microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs).

`tools/release/windows_packages.sh` writes them. Change them there.

**Do not send the files of 0.7.0.** The first version for Microsoft is 0.7.1. If a person starts 0.7.0 in the
program's own folder, the workbooks are in that folder, and winget deletes them with the program. From 0.7.1
on, the program has to prevent this.

## Send a version to Microsoft

Only the owner does this. It is a public pull request from a personal GitHub account, and the first one
needs an agreement with Microsoft. It works in the browser, on any computer.

Before you start, `tools/ci.sh windows-packages-check main` must be green, in both of its jobs.

1. Look for an open request for the same package: <https://github.com/microsoft/winget-pkgs/pulls?q=Alephgrid>.
   If there is one for this version, stop. Look also for the folder
   <https://github.com/microsoft/winget-pkgs/tree/master/manifests/a/Alephgrid>. If it is there, somebody
   already sent the package, and your request is a new version (step 7).
2. Open <https://github.com/microsoft/winget-pkgs> and choose **Fork**, then **Create fork**. Later, open
   your fork and choose **Sync fork** instead.
3. In your fork, open the list of branches, type `alephgrid-X.Y.Z`, and choose **Create branch**. Put the
   version in place of `X.Y.Z`, here and below.
4. On that branch choose **Add file**, then **Create new file**. In the field for the name, type this
   path. Each `/` makes a folder:

   `manifests/a/Alephgrid/Alephgrid/X.Y.Z/Alephgrid.Alephgrid.yaml`

   Paste the whole text of the file with the same name from
   `packaging/winget/manifests/a/Alephgrid/Alephgrid/X.Y.Z/`. Choose **Commit changes**, and commit to
   your branch.
5. Do the same for the other two files, in the same folder:
   `Alephgrid.Alephgrid.installer.yaml` and `Alephgrid.Alephgrid.locale.en-US.yaml`.
6. Choose **Contribute**, then **Open pull request**. Check that it goes to `microsoft/winget-pkgs`,
   branch `master`, and that it changes three files and nothing else. One request holds one version.
   Compare the line `InstallerSha256` on the page with the one in our file.
7. Title: `New package: Alephgrid.Alephgrid version X.Y.Z`. For a later version:
   `New version: Alephgrid.Alephgrid version X.Y.Z`.
8. Fill in the form of the request. Tick only what is true. The two lines about `winget validate` and
   `winget install` ask for a local test. Our check runs both commands on a Windows machine of CircleCI.
   Write that in the description, with the link to the run.
9. Choose **Create pull request**.
10. The first time, a bot asks for Microsoft's Contributor License Agreement. Open its link, read the
    agreement, and accept it only if you agree. Nobody can do this for you. It is once for all of
    Microsoft's repositories.
11. Wait for the automatic checks, and then for a moderator. They write into the request. If a check
    finds something, change `tools/release/windows_packages.sh` here first, then the files in your
    branch. If a scanner takes the program for malware, report the file to Microsoft as a mistake at
    <https://www.microsoft.com/wdsi/filesubmission>.

After it is merged, try `winget install --id Alephgrid.Alephgrid -e` on a Windows computer. Use a normal
terminal, not one started with "Run as administrator": winget refuses there. If you have only an
administrator's terminal, add `--scope machine`, also when you remove it. Only after this test put the
line into the README, as [RELEASING.md](../../docs/RELEASING.md#winget-and-scoop) says.

winget leaves Windows' mark for downloaded files on the program. Started from a terminal, it runs without
a question. We saw this only on Windows Server 2022, not on Windows 10 or 11.
After you remove it, a folder for the version stays in `%TEMP%\WinGet`, without the zip and the program.
