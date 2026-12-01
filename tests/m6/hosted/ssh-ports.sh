# Sourced by the SSH load scripts (F177, `decisions/OPEN-QUESTIONS.md`): the client orb's network answers nothing on
# the source ports below (the port survey of 2026-12-01; `DEAD_PORTS` in b024a.mjs holds the same list), so hold them
# back from the kernel before any connection, or stop; and dial every SSH connection through `b024a-dial.mjs`, which
# appends each connection's source port to $B024A_PORT_FILE.
#   . tests/m6/hosted/ssh-ports.sh <port file>    then add "$SSH_DIAL" to the ssh command
ssh_ports_file=${1:?port file}
ssh_ports_band=49152,49955,51001-51020
ssh_ports_ok() {
  python3 - "$ssh_ports_band" <<'PY'
import sys
spans = lambda t: [tuple(map(int, (p.split("-") * 2)[:2])) for p in t.strip().split(",") if p]
held = spans(open("/proc/sys/net/ipv4/ip_local_reserved_ports").read())
want = [p for lo, hi in spans(sys.argv[1]) for p in range(lo, hi + 1)]
sys.exit(0 if all(any(a <= p <= b for a, b in held) for p in want) else 1)
PY
}
if ! ssh_ports_ok; then
  ssh_ports_now=$(cat /proc/sys/net/ipv4/ip_local_reserved_ports)
  sudo -n sysctl -q -w "net.ipv4.ip_local_reserved_ports=${ssh_ports_now:+$ssh_ports_now,}$ssh_ports_band" \
    || { echo "ssh-ports: cannot reserve source ports $ssh_ports_band" >&2; exit 1; }
  ssh_ports_ok || { echo "ssh-ports: source ports $ssh_ports_band not reserved" >&2; exit 1; }
fi
export B024A_PORT_FILE=$ssh_ports_file
SSH_DIAL="-o ProxyCommand=\"$(command -v node) $(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/b024a-dial.mjs %h %p\""
