#!/usr/bin/env bash
# Usage: sudo bash publish.sh /absolute/path/site.tar.gz
# Archive contents: dist/ and deploy/. Never package application source or secrets.
set -euo pipefail
umask 022
archive="${1:?Pass the website release archive}"
[[ "$EUID" -eq 0 && -f "$archive" && ! -L "$archive" ]] || exit 1
base=/var/www/tktiku-site
release="$base/releases/$(date -u +%Y%m%dT%H%M%SZ)"
[[ ! -e "$release" ]] || exit 1
install -d -m 755 "$base/releases" "$release"
python3 -I - "$archive" "$release" <<'PY'
import pathlib, sys, tarfile
archive, release = sys.argv[1:]
with tarfile.open(archive, 'r:gz') as source:
    members = source.getmembers()
    for member in members:
        path = pathlib.PurePosixPath(member.name)
        if path.is_absolute() or '..' in path.parts or not path.parts or path.parts[0] not in ('dist', 'deploy'):
            raise SystemExit('Unexpected archive path')
        if not (member.isfile() or member.isdir()) or member.size > 5_000_000:
            raise SystemExit('Unexpected archive entry')
    if sum(member.size for member in members) > 10_000_000:
        raise SystemExit('Archive too large')
    source.extractall(release, filter='data')
PY
test -s "$release/dist/index.html"
test -s "$release/deploy/nginx.conf"
# The installer and signed update manifest must be published before the site.
curl --connect-timeout 5 --max-time 15 --noproxy '*' -fsS https://api.tktiku.cn/updates/latest.json -o "$release/preflight-latest.json"
python3 -I - "$release/dist/index.html" "$release/preflight-latest.json" <<'PY'
import json, pathlib, re, sys
html = pathlib.Path(sys.argv[1]).read_text(encoding='utf-8')
manifest = json.loads(pathlib.Path(sys.argv[2]).read_text(encoding='utf-8'))
match = re.search(r'data-fallback-version="([0-9]+\.[0-9]+\.[0-9]+)"', html)
if not match or match[1] != manifest.get('version'):
    raise SystemExit('Website fallback and published desktop update versions differ; publish the verified installer first')
expected = f"https://api.tktiku.cn/updates/files/tktiku-desktop_{match[1]}_windows_x86_64-setup.exe"
if manifest.get('platforms', {}).get('windows-x86_64', {}).get('url') != expected:
    raise SystemExit('Unexpected installer URL')
PY
find "$release" -type d -exec chmod 755 {} +
find "$release" -type f -exec chmod 644 {} +
previous=$(readlink "$base/current" || true)
[[ ! -e "$base/current" || -L "$base/current" ]] || { echo 'Current is not a managed symlink'; exit 1; }
config=/etc/nginx/sites-available/tktiku.cn
enabled=/etc/nginx/sites-enabled/tktiku.cn
# 在切换 current 软链与覆盖站点配置前先校验 sites-enabled 软链状态，避免校验失败触发破坏性回滚
if [[ -e "$enabled" || -L "$enabled" ]]; then
    [[ -L "$enabled" && "$(readlink -f "$enabled")" == "$(readlink -f "$config")" ]] || {
        echo 'sites-enabled/tktiku.cn does not point to managed site config'
        exit 1
    }
fi
stamp=$(date -u +%Y%m%dT%H%M%SZ)
had_config=0
had_enabled=0
if [[ -f "$config" ]]; then
    had_config=1
    cp -a "$config" "$config.before-$stamp"
fi
if [[ -L "$enabled" || -e "$enabled" ]]; then
    had_enabled=1
fi
rollback() {
    rm -f "$base/next-$stamp"
    if [[ "$had_config" -eq 1 && -f "$config.before-$stamp" ]]; then
        cp -a "$config.before-$stamp" "$config"
    elif [[ "$had_config" -eq 0 ]]; then
        rm -f "$config"
    fi
    if [[ "$had_enabled" -eq 0 ]]; then
        rm -f "$enabled"
    fi
    if [[ -n "$previous" ]]; then
        ln -s "$previous" "$base/rollback-$stamp"
        mv -Tf "$base/rollback-$stamp" "$base/current"
    else
        rm -f "$base/current"
    fi
    nginx -t && systemctl reload nginx
}
trap 'rollback' ERR
ln -s "$release/dist" "$base/next-$stamp"
mv -Tf "$base/next-$stamp" "$base/current"
install -m 644 "$release/deploy/nginx.conf" "$config"
if [[ ! -L "$enabled" ]]; then
    ln -s "$config" "$enabled"
fi
nginx -t
systemctl reload nginx
# Reload returns before new workers necessarily start accepting TLS connections.
# Retry read-only checks briefly while retaining full certificate validation.
curl --retry 5 --retry-delay 1 --retry-all-errors --connect-timeout 5 --max-time 15 --noproxy '*' --resolve tktiku.cn:443:127.0.0.1 -fsS https://tktiku.cn/ -o "$release/served-index.html"
cmp "$release/dist/index.html" "$release/served-index.html"
curl --connect-timeout 5 --max-time 15 --noproxy '*' --resolve tktiku.cn:443:127.0.0.1 -fsS https://tktiku.cn/updates/latest.json -o "$release/served-latest.json"
cmp "$release/preflight-latest.json" "$release/served-latest.json"
curl --connect-timeout 5 --max-time 15 --noproxy '*' -fsS http://127.0.0.1:8080/health/ready
trap - ERR
printf '\nPublished website: %s\nPrevious release: %s\n' "$release" "$previous"
sha256sum "$release/dist/index.html"
