set -eu
export PATH=/usr/sbin:/usr/bin:/sbin:/bin

groupadd --gid 60844 silas
useradd --uid 60844 --gid 60844 --no-create-home --home-dir /nonexistent --shell /usr/sbin/nologin silas
passwd --lock root >/dev/null
passwd --lock silas >/dev/null

mkdir -p /usr/local/lib/silas /var/lib/silas/homes
chmod 0711 /var/lib/silas /var/lib/silas/homes
cat > /usr/local/lib/silas/boot <<'BOOT'
#!/usr/bin/python3 -I
import sys
exec(compile(sys.stdin.buffer.read(int(sys.stdin.buffer.readline())), "launcher", "exec"))
BOOT
chmod 0755 /usr/local/lib/silas/boot

cat > /etc/wsl.conf <<'CONF'
[automount]
enabled=false
mountFsTab=false

[interop]
enabled=false
appendWindowsPath=false

[user]
default=silas

[boot]
systemd=false

[gpu]
enabled=false
CONF
