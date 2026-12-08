# Ticket 29 check without eyes on the screen. Run on the Device as root:
#   ssh ... tinything 'sh -s' < timeline.sh
# with /run/scanmon built from scanmon.c (static aarch64, built as in the
# ticket's 2026-12-08 note). Watches what OSD1 scans for 80 s; makes the
# Device app exit at once (restarted every second, as a crashing Device app)
# from 3 s to 63 s, then puts it back. Pass: no "tick" line with non-black
# pixels while the drop-in is on.
D=/run/systemd/system/tinything-app.service.d
L=/run/timeline.log
: > $L
/run/scanmon 80 >> $L 2>&1 &
sleep 3
mkdir -p $D
printf '[Service]\nType=simple\nExecStart=\nExecStart=/bin/false\n' > $D/zz-crash.conf
systemctl daemon-reload; systemctl restart tinything-app
echo "drop-in on" >> $L
sleep 60
rm -r $D; systemctl daemon-reload; systemctl restart tinything-app
echo "drop-in off" >> $L
wait
grep -v tick $L
echo "--- ticks with non-black content while the drop-in was on:"
awk '/drop-in on/{on=1} /drop-in off/{on=0} on && /tick/ && !/nonblack%=0\/0\/0/' $L
