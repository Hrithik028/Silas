set -eu
export PATH=/usr/sbin:/usr/bin:/sbin:/bin DEBIAN_FRONTEND=noninteractive

if [ -e /mnt/c/Windows ]; then
  echo "Windows drives are still visible inside the sandbox." >&2
  exit 1
fi

apt() {
  apt-get -y -q -o Acquire::Retries=3 "$@" </dev/null
}

apt update
apt upgrade --no-install-recommends
apt install --no-install-recommends \
  bubblewrap nftables python3 python3-pip python3-venv python3-openpyxl python3-pandas nodejs npm \
  git curl ca-certificates jq ripgrep sqlite3 poppler-utils pandoc file less procps unzip zip util-linux
apt-get clean
rm -rf /var/lib/apt/lists/*

find / -xdev -type f -perm /6000 -exec chmod a-s {} +
