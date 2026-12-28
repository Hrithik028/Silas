#!/bin/bash
# pc.sh start|code : the real Silas under Xvfb
export DISPLAY=:77 XDG_DATA_HOME=$RUNNER_TEMP/pc XDG_CONFIG_HOME=$RUNNER_TEMP/pc/cfg
mkdir -p $XDG_DATA_HOME/silas
c(){ xdotool mousemove $1 $2 click 1; sleep 2; }
case $1 in
start)
  pgrep Xvfb >/dev/null || (Xvfb :77 -screen 0 1300x900x24 >/dev/null 2>&1 &); sleep 1
  [ -f $XDG_DATA_HOME/silas/remote.json ] || python3 -c "import hashlib,json;json.dump({'enabled':True,'port':8740,'devices':[{'id':'seed','name':'Seed','tokenHash':hashlib.sha256(b'seed').hexdigest(),'pairedAt':0,'lastSeenAt':0}]},open('$XDG_DATA_HOME/silas/remote.json','w'))"
  setsid dbus-run-session $GITHUB_WORKSPACE/silas/target/debug/silas > $RUNNER_TEMP/pc.log 2>&1 &
  ;;
code) c 291 817; c 1020 140; c 1060 597; import -window root $RUNNER_TEMP/out/pc-phones.png; zbarimg -q --raw $RUNNER_TEMP/out/pc-phones.png 2>/dev/null | grep pair= ;;
away) (setsid xclock >/dev/null 2>&1 &); sleep 2; xdotool windowfocus $(xdotool search --class xclock | tail -1); sleep 1; xdotool getwindowfocus getwindowname ;;
esac
