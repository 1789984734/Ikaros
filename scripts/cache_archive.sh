#!/usr/bin/env bash
set -euo pipefail

# 两个平台都只复用通过官方 SHA-256 校验的下载文件。
cache_dir=${1:?需要下载缓存目录}
url=${2:?需要官方发布包地址}
expected=${3:?需要 SHA-256 校验值}
filename=${url##*/}

matches_sha256() {
    local hash
    hash=$(shasum -a 256 < "$1") && [[ ${hash%% *} == "$expected" ]]
}

mkdir -p "$cache_dir"
if [[ -f "$cache_dir/$filename" ]] && matches_sha256 "$cache_dir/$filename"; then
    exit 0
fi

download_dir=$(mktemp -d "$cache_dir/.download.XXXXXXXX")
trap 'rm -rf "$download_dir"' EXIT
trap 'exit 1' HUP INT TERM
echo "正在下载 $filename"
curl --fail --location --silent --show-error --retry 3 "$url" -o "$download_dir/$filename"
if ! matches_sha256 "$download_dir/$filename"; then
    echo "$filename 的 SHA-256 校验失败" >&2
    exit 1
fi
mv -f "$download_dir/$filename" "$cache_dir/$filename"
