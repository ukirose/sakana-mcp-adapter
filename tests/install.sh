#!/bin/sh
# Test install.sh. A local folder takes the place of a release on GitHub, and a
# one-line script takes the place of the program. HOME is always a temporary folder.
set -eu
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
work=$(cd "$work" && pwd)
home=$work/home
release=$work/release
fake=$work/fake
mkdir "$fake"

fail() {
  echo "FAILED: $1" >&2
  cat "$work/output" >&2
  exit 1
}

# publish COMMAND: write a release with one archive for each platform. The program in
# each archive runs COMMAND.
publish() {
  rm -rf "$release"
  mkdir "$release"
  for target in aarch64-apple-darwin x86_64-apple-darwin \
    aarch64-unknown-linux-musl x86_64-unknown-linux-musl; do
    mkdir "$work/sakana-mcp-$target"
    printf '#!/bin/sh\n%s\n' "$1" >"$work/sakana-mcp-$target/sakana-mcp"
    chmod +x "$work/sakana-mcp-$target/sakana-mcp"
    tar -czf "$release/sakana-mcp-$target.tar.gz" -C "$work" "sakana-mcp-$target"
    rm -r "$work/sakana-mcp-$target"
  done
  (cd "$release" && shasum -a 256 sakana-mcp-* >SHA256SUMS)
}

run() {
  HOME=$home SAKANA_MCP_RELEASE=$release sh install.sh "$@" >"$work/output" 2>&1
}

says() {
  grep -qF -- "$1" "$work/output" || fail "the output lacks: $1"
}

files() {
  (cd "$home" && find . | LC_ALL=C sort)
}

# accept TEXT [ARGUMENT...]: install.sh succeeds and says TEXT.
accept() {
  text=$1
  shift
  run "$@" || fail 'install.sh failed'
  says "$text"
}

# refuse TEXT [ARGUMENT...]: install.sh fails, says TEXT, and leaves the files as they were.
refuse() {
  text=$1
  shift
  before=$(files)
  if run "$@"; then fail 'install.sh succeeded'; fi
  says "$text"
  [ "$(files)" = "$before" ] || fail "install.sh changed the files: $(files)"
}

# start NAME: begin a test with an empty HOME and an intact release.
start() {
  echo "$1"
  rm -rf "$home"
  mkdir "$home"
  publish 'echo sakana-mcp 1.0.0'
}

start 'good install'
accept "Installed sakana-mcp 1.0.0 in $home/.local/bin"
[ "$(files)" = '.
./.local
./.local/bin
./.local/bin/sakana-mcp' ] || fail "unexpected files: $(files)"
[ "$("$home/.local/bin/sakana-mcp")" = 'sakana-mcp 1.0.0' ] || fail 'wrong program'

start 'folder that is not on PATH'
accept "$home/my tools is not on your PATH." --dir "$home/my tools"
[ -x "$home/my tools/sakana-mcp" ] || fail 'no program'

start 'folder that is on PATH'
path=$PATH
PATH=$PATH:$home/.local/bin
accept 'Installed'
PATH=$path
if grep -F 'PATH' "$work/output"; then fail 'a needless message about PATH'; fi

start 'second run'
accept 'Installed sakana-mcp 1.0.0'
publish 'echo sakana-mcp 2.0.0'
accept 'Installed sakana-mcp 2.0.0'
publish 'exit 1'
refuse 'The program does not run on this computer. Nothing was installed.'
[ "$("$home/.local/bin/sakana-mcp")" = 'sakana-mcp 2.0.0' ] || fail 'wrong program'

start 'wrong checksum'
for archive in "$release"/*.tar.gz; do echo >>"$archive"; done
refuse 'is not the one in SHA256SUMS. Nothing was installed.'

start 'missing checksum'
echo >"$release/SHA256SUMS"
refuse 'is not the one in SHA256SUMS. Nothing was installed.'

start 'missing archive, with an empty folder that existed before'
mkdir -p "$home/.local/bin"
rm "$release"/*.tar.gz
refuse 'Nothing was installed.'

# mkdir would make "new" and then reach the empty folder "bin" through it. The cleanup
# must not take "bin" for a folder that mkdir made.
start 'folder behind .. in one that does not exist'
mkdir "$home/bin"
rm "$release"/*.tar.gz
refuse 'uses .. below a folder that does not exist. Nothing was installed.' --dir "$home/new/../bin"

start 'wrong arguments'
refuse 'Usage: install.sh' latest
refuse 'Specify a folder after --dir. To use the default, omit --dir and set HOME. Nothing was installed.' --dir

# From here on, uname reports the platform in $platform.
cat >"$fake/uname" <<'END'
#!/bin/sh
case $1 in
  -s) echo "${platform% *}" ;;
  -m) echo "${platform#* }" ;;
esac
END
chmod +x "$fake/uname"
PATH=$fake:$PATH
export platform

for pair in 'Darwin arm64=aarch64-apple-darwin' 'Darwin x86_64=x86_64-apple-darwin' \
  'Linux aarch64=aarch64-unknown-linux-musl' 'Linux x86_64=x86_64-unknown-linux-musl'; do
  platform=${pair%=*}
  start "archive for $platform"
  accept "Getting sakana-mcp-${pair#*=}.tar.gz from"
done

for platform in 'FreeBSD amd64' 'Linux riscv64' 'MINGW64_NT-10.0 x86_64'; do
  start "unknown platform $platform"
  refuse "This installer does not support $platform. It supports macOS and Linux"
done

# A download of install.sh can stop after any byte. Every byte of the last line counts.
# Before it, the function is incomplete or nobody calls it, so whole lines are enough.
platform='Linux x86_64'
start 'cut download'
piped() {
  HOME=$home SAKANA_MCP_RELEASE=$release sh >"$work/output" 2>"$work/errors" || :
}
nothing() {
  [ ! -s "$work/output" ] || fail "the first $1 of install.sh ran"
  [ "$(files)" = . ] || fail "the first $1 of install.sh wrote a file"
}
size=$(wc -c <install.sh)
n=$(wc -l <install.sh)
while [ "$n" -gt 0 ]; do
  n=$((n - 1))
  head -n "$n" install.sh | piped
  nothing "$n lines"
done
n=$((size - $(tail -n 1 install.sh | wc -c)))
while [ "$n" -lt $((size - 2)) ]; do
  n=$((n + 1))
  head -c "$n" install.sh | piped
  nothing "$n bytes"
done
piped <install.sh
says 'Installed sakana-mcp 1.0.0'

# From here on, install.sh asks GitHub. A script takes the place of curl. It notes its
# arguments and copies the file from the local folder.
cat >"$fake/curl" <<'END'
#!/bin/sh
echo "$*" >>"$log"
while [ $# -gt 2 ]; do shift; done
cp "$release/${2##*/}" "$1"
END
chmod +x "$fake/curl"
log=$work/log
export log release
run() {
  : >"$log"
  HOME=$home sh install.sh "$@" >"$work/output" 2>&1
}

github=https://github.com/ukirose/sakana-mcp-adapter/releases
for pair in "=$github/latest/download" "1.0.0=$github/download/v1.0.0" "v1.0.0=$github/download/v1.0.0"; do
  version=${pair%%=*}
  start "download of ${version:-the latest release}"
  accept 'Installed sakana-mcp 1.0.0' ${version:+"$version"}
  for file in SHA256SUMS sakana-mcp-x86_64-unknown-linux-musl.tar.gz; do
    grep -q -- "^--proto =https .* ${pair#*=}/$file\$" "$log" || fail "wrong download: $(cat "$log")"
  done
done

start 'interrupted download'
cat >"$fake/curl" <<'END'
#!/bin/sh
kill -TERM "$PPID"
END
refuse 'Getting'

echo 'All tests of install.sh passed.'
