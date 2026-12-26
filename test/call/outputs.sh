#!/bin/bash
# Tries that the others on a call are heard from the output the call's program
# plays to, with two silent outputs and a pretend call, in a sound server of
# its own. Run it in a container that has pipewire, pipewire-pulse, wireplumber,
# pulseaudio-utils, dbus-x11 and python3:
#
#   docker run --rm -v <call_samples>:/call_samples -v $PWD/test/call/outputs.sh:/o.sh <image> bash /o.sh
#
# The call plays a 400 Hz tone. Another program plays 2000 Hz on the default
# output. What Steer would send to the speech service is measured each second.
export XDG_RUNTIME_DIR=/tmp/run HOME=/tmp/home
mkdir -p -m 700 $XDG_RUNTIME_DIR $HOME
eval "$(dbus-launch --sh-syntax)"
(pipewire & sleep 1; wireplumber & pipewire-pulse &) >/tmp/pw.log 2>&1
sleep 3
pactl load-module module-null-sink sink_name=speakers >/dev/null
USB=$(pactl load-module module-null-sink sink_name=usb)
pactl load-module module-null-sink sink_name=air >/dev/null
pactl load-module module-remap-source master=air.monitor source_name=mic >/dev/null
sleep 1; pactl set-default-sink speakers; pactl set-default-source mic
tone() { python3 -c "
import array,math,sys
sys.stdout.buffer.write(array.array('h',[int(6000*math.sin(2*math.pi*$1*i/16000)) for i in range(16000*60)]).tobytes())"; }
tone 400 >/tmp/call; tone 2000 >/tmp/other
R="--raw --format=s16le --rate=16000 --channels=1"
/call_samples follow /tmp/heard 34 &
sleep 1
parecord $R --client-name=Talk --device=mic >/dev/null & MIC=$!
pacat -p $R --client-name=Talk --device=${1:-speakers} /tmp/call & CALL=$!
pacat -p $R --client-name=Music --device=speakers /tmp/other &
sleep 8
echo "--- the call moves to usb"
pactl move-sink-input $(pactl list sink-inputs | awk '/^Sink Input/{n=substr($3,2)} /application.name = "Talk"/{print n; exit}') usb
sleep 7
echo "--- usb is unplugged"
pactl unload-module $USB
sleep 6
echo "--- the call is over"
kill $MIC $CALL
sleep 12
python3 - <<'X'
import array, math
a = array.array('h', open('/tmp/heard', 'rb').read())
def level(x, f):
    s = sum(v * math.sin(2 * math.pi * f * i / 16000) for i, v in enumerate(x))
    c = sum(v * math.cos(2 * math.pi * f * i / 16000) for i, v in enumerate(x))
    return round(2 * math.hypot(s, c) / len(x))
print('second: the call (400 Hz), the other program (2000 Hz)')
for n in range(0, len(a) - 15999, 16000):
    x = a[n:n + 16000]
    print(f'{n // 16000:3}: {level(x, 400):5} {level(x, 2000):5}')
X
