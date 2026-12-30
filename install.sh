#!/bin/sh
# Install sakana-mcp from a release on GitHub. You need curl, tar, and either sha256sum or shasum.
#
# Installation starts only after the shell reads the closing brace on the last line.
# Tests can use SAKANA_MCP_RELEASE to read files from a local folder instead of GitHub.

main() {
  set -eu

  usage='Usage: install.sh [VERSION] [--dir FOLDER]
  VERSION  A version number such as 0.1.0. The default is the latest release.
  FOLDER   Where to put sakana-mcp. The default is ~/.local/bin.'

  fail() {
    printf 'install.sh: %s Nothing was installed.\n' "$1" >&2
    exit 1
  }

  releases=https://github.com/ukirose/sakana-mcp-adapter/releases
  from=$releases/latest/download
  dir=${HOME:+$HOME/.local/bin}
  while [ $# -gt 0 ]; do
    case $1 in
      [0-9]* | v[0-9]*) from=$releases/download/v${1#v} ;;
      --dir)
        dir=${2:-}
        [ $# -eq 1 ] || shift
        ;;
      -h | --help)
        printf '%s\n' "$usage"
        exit
        ;;
      *)
        printf '%s\n' "$usage" >&2
        exit 1
        ;;
    esac
    shift
  done
  from=${SAKANA_MCP_RELEASE:-$from}

  platform="$(uname -s) $(uname -m)"
  case $platform in
    'Darwin arm64') target=aarch64-apple-darwin ;;
    'Darwin x86_64') target=x86_64-apple-darwin ;;
    'Linux aarch64') target=aarch64-unknown-linux-musl ;;
    'Linux x86_64') target=x86_64-unknown-linux-musl ;;
    *) fail "This installer does not support $platform. It supports macOS and Linux on arm64 and x86_64." ;;
  esac
  name=sakana-mcp-$target

  [ -n "$dir" ] || fail 'Specify a folder after --dir. To use the default, omit --dir and set HOME.'
  case $dir in
    /*) ;;
    *) dir=$PWD/$dir ;;
  esac
  [ ! -d "$dir/sakana-mcp" ] || fail "$dir/sakana-mcp is a folder."

  # Work in a hidden folder inside FOLDER, so that one rename installs the program.
  # On exit, remove the hidden folder.
  # Then try to remove any empty folders that mkdir created.
  existing=$dir
  while [ ! -d "$existing" ]; do existing=$(dirname "$existing"); done
  case ${dir#"$existing"}/ in
    */../*) fail "$dir uses .. below a folder that does not exist." ;;
  esac
  work=
  code=
  clean() {
    [ -z "$work" ] || rm -rf "$work"
    while [ "$dir" != "$existing" ]; do
      rmdir "$dir" 2>/dev/null || :
      dir=$(dirname "$dir")
    done
  }
  trap 'code=$?; clean; exit "$code"' EXIT
  trap 'exit 1' HUP INT PIPE TERM
  mkdir -p "$dir" || fail "Cannot create $dir."
  work=$(mktemp -d "$dir/.sakana-mcp.XXXXXX") || fail "Cannot write to $dir."

  fetch() {
    case $from in
      https://*) curl --proto '=https' -fsSL --retry 3 -o "$work/$1" "$from/$1" ;;
      *) cp "$from/$1" "$work/$1" ;;
    esac || fail "Cannot get $1 from $from."
  }
  printf 'Getting %s.tar.gz from %s\n' "$name" "$from"
  fetch SHA256SUMS
  fetch "$name.tar.gz"

  if command -v sha256sum >/dev/null; then
    sum=$(sha256sum <"$work/$name.tar.gz")
  else
    sum=$(shasum -a 256 <"$work/$name.tar.gz")
  fi || fail 'Cannot run sha256sum or shasum.'
  grep -qxF "${sum%% *}  $name.tar.gz" "$work/SHA256SUMS" ||
    fail "The checksum of $name.tar.gz is not the one in SHA256SUMS."

  tar -xzof "$work/$name.tar.gz" -C "$work" "$name/sakana-mcp" ||
    fail "Cannot unpack $name.tar.gz."
  version=$("$work/$name/sakana-mcp" --version) ||
    fail 'The program does not run on this computer.'
  mv -f "$work/$name/sakana-mcp" "$dir/sakana-mcp" ||
    fail "Cannot write $dir/sakana-mcp."

  shown=$(cd "$dir" && pwd)
  printf 'Installed %s in %s\n' "$version" "$shown"
  case :$PATH: in
    *":$shown:"* | *":$shown/:"*) ;;
    *) printf '%s is not on your PATH. Add it, or type the full path of the program.\n' "$shown" ;;
  esac
}

# The braces turn a cut inside this line into a syntax error.
{ main "$@"; }
