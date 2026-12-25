# Sourced by the build scripts: the newest stable releases of what we bundle
# or build with, and the checksums their authors publish next to them.
# The checksums come from the same release page as the archives: they catch
# a broken download, not a compromised release.

# latest_tag OWNER/REPO: the tag of the newest stable (non-pre-release)
# release, from GitHub's releases/latest redirect (no API rate limit).
latest_tag() {
    tag=$(curl -fsSI --retry 3 --retry-delay 5 --connect-timeout 20 "https://github.com/$1/releases/latest" |
        sed -n 's|^[Ll]ocation: .*/tag/\([^[:space:]]*\).*|\1|p')
    [ -n "$tag" ] || { echo "cannot find the latest release of $1" >&2; return 1; }
    echo "$tag"
}

# Xray-core releases that broke DUORAY, each with the one used instead
# while it is still the newest; a later release is taken again as it comes.
#   v26.10.31: XHTTP packet-up uploads (xhttp over TLS, mode auto) crash xray
#   at once: SIGSEGV in splithttp (*Config).FillPacketRequest. 26.10.21 works.
#   v26.11.9: no change to splithttp since v26.10.31, so the crash above is
#   most likely still there (not reproduced either way: the server it hit is
#   gone from the subscription); also a new default uTLS fingerprint and
#   REALITY library. Kept on 26.10.21 until a release is checked.
#   v26.12.22: rejects settings.vnext in VLESS outbounds, including those
#   generated from share links and existing JSON subscriptions.
XRAY_BROKEN="v26.10.31=v26.10.21 v26.11.9=v26.10.21 v26.12.22=v26.10.21"

# latest_xray: the newest stable Xray-core release that is not broken.
latest_xray() {
    tag=$(latest_tag XTLS/Xray-core) || return 1
    for pair in $XRAY_BROKEN; do
        if [ "$tag" = "${pair%%=*}" ]; then
            echo "xray $tag is known broken, using ${pair#*=}" >&2
            tag=${pair#*=}
        fi
    done
    echo "$tag"
}

# xray_sha256 TAG ZIP: SHA-256 of an Xray-core archive, from its .dgst file.
xray_sha256() {
    sha=$(curl -fsSL --retry 3 --retry-delay 5 --connect-timeout 20 "https://github.com/XTLS/Xray-core/releases/download/$1/$2.dgst" |
        sed -n 's/^SHA2-256= *//p')
    [ -n "$sha" ] || { echo "no SHA-256 published for xray $1 $2" >&2; return 1; }
    echo "$sha"
}
