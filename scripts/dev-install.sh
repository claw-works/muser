#!/bin/sh
# 开发时用：编好的 muser 直接装到本机（~/.local/bin/muser 指着的那个位置），不用每次写仓库里的路径。
#   scripts/dev-install.sh            编（release）并安装
#   scripts/dev-install.sh --no-build 只把已经编好的装过去
# 和 scripts/install.sh 的布局一样：~/.local/share/muser/<名字>/ 放程序和文档，current 指过去，~/.local/bin 里是链接。
set -e
cd "$(dirname "$0")/.."
[ "$1" = "--no-build" ] || cargo build --release -p muser-cli -p muser-mcp
HOME_DIR="${MUSER_HOME:-$HOME/.local/share/muser}"
BIN_DIR="${MUSER_BIN:-$HOME/.local/bin}"
DEST="$HOME_DIR/dev-local"
mkdir -p "$DEST" "$BIN_DIR"
# 先写到旁边再改名：正在跑的 muser（studio、录字页）手里还是旧文件，不会被写坏
for b in muser muser-mcp; do
    [ -f "target/release/$b" ] || continue
    cp "target/release/$b" "$DEST/.$b.new" && mv -f "$DEST/.$b.new" "$DEST/$b"
done
for f in SKILLS.md TOOLS.md README.md README.zh-CN.md ARCHITECTURE.md; do [ -f "$f" ] && cp "$f" "$DEST/"; done
for d in skills samples; do rm -rf "$DEST/$d"; cp -R "$d" "$DEST/$d"; done
ln -sfn dev-local "$HOME_DIR/current"
for b in muser muser-mcp; do ln -sf "$HOME_DIR/current/$b" "$BIN_DIR/$b"; done
echo "installed: $("$BIN_DIR/muser" --version)  ->  $DEST"
