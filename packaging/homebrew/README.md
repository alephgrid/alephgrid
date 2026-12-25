# Homebrew tap for Alephgrid

[Alephgrid](https://alephgrid.dev) is an open-source spreadsheet for data that does not fit in a
spreadsheet. This tap installs its released binaries on macOS and Linux, on Apple silicon, Intel
and arm64.

## Install

```sh
brew install alephgrid/tap/alephgrid
alephgrid
```

Use the full name. It adds the tap and tells Homebrew to trust this one formula. Alephgrid opens
in your browser. It keeps workbooks in the folder `alephgrid-data`, inside the folder you start it
from. To find the same workbooks every time, name one folder:

```sh
alephgrid --data-dir ~/alephgrid-data
```

## Upgrade

```sh
brew update
brew upgrade alephgrid/tap/alephgrid
```

## Uninstall

```sh
brew uninstall alephgrid/tap/alephgrid
brew untap alephgrid/tap
```

Your workbooks stay where they are. Delete their folder yourself if you no longer need it.

## If the install stops

* **"Your Command Line Tools are too outdated"**: Homebrew asks for current Apple tools before it
  installs from a tap without bottles, even when nothing is compiled. Update them in System
  Settings → General → Software Update, or follow the commands that Homebrew prints.
* **Linux**: the binaries need glibc 2.31 or newer (Debian 11, Ubuntu 20.04, RHEL 9 or newer) and
  the system's C++ library (`libstdc++`), which comes with the build tools Homebrew requires.

## Issues

Please report problems, also with this formula, at
[alephgrid/alephgrid](https://github.com/alephgrid/alephgrid/issues).

The files here are copied from `packaging/homebrew/` in that repository. Change them there: the
next release overwrites changes made here.
