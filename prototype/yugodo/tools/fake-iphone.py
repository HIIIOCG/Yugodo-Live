"""A stand-in for an iPhone running iFacialMocap, for testing pairing without a phone.

Two ways a real phone connects, both simulated here:

* default (the PC finds the phone): wait on UDP 49983 for iFacialMocap's
  handshake, which yugodo broadcasts when the face card's phone IP is left
  blank; then send face frames back to whoever sent it, like the app does.
* --push IP: the app has the PC's address typed in its own settings and
  sends without any handshake.

Frames come from a recording (one iFacialMocap v1 frame per line), 60 fps.
The handshake mode has to run on another machine than yugodo (a second
PC on the same Wi-Fi): on one PC, Windows refuses a second socket on UDP
49983 while yugodo holds it (WinError 10013). --push works on the same PC.

    python tools/fake-iphone.py --seconds 10
    python tools/fake-iphone.py --push 192.168.1.40 --seconds 10
"""

import argparse
import pathlib
import socket
import sys
import time

PORT = 49983
HANDSHAKE = b"iFacialMocap_sahuasouryya9218sauhuiayeta91555dy3719"
HERE = pathlib.Path(__file__).resolve().parent
DEFAULT_RECORDING = HERE.parent.parent / "samples" / "generated" / "synthetic-face-30s.txt"


def wait_for_handshake(timeout):
    listener = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(("0.0.0.0", PORT))
    listener.settimeout(0.5)
    deadline = time.monotonic() + timeout
    try:
        while time.monotonic() < deadline:
            try:
                data, sender = listener.recvfrom(2048)
            except socket.timeout:
                continue
            if data.strip() == HANDSHAKE:
                return sender[0]
            # Our own frames or anything else on the port: ignore.
    finally:
        listener.close()
    return None


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--push", metavar="IP", help="send to this PC address without waiting for a handshake")
    ap.add_argument("--seconds", type=float, default=10.0, help="how long to send frames")
    ap.add_argument("--wait", type=float, default=15.0, help="how long to wait for the handshake")
    ap.add_argument("--recording", default=str(DEFAULT_RECORDING))
    args = ap.parse_args()

    frames = [
        line.strip()
        for line in pathlib.Path(args.recording).read_text(encoding="utf-8").splitlines()
        if line.strip() and not line.startswith("#")
    ]
    if not frames:
        sys.exit("the recording has no frames")

    if args.push:
        target = args.push
        print(f"push mode: sending to {target}:{PORT}")
    else:
        print(f"waiting up to {args.wait:.0f} s for the handshake on UDP {PORT} ...")
        target = wait_for_handshake(args.wait)
        if target is None:
            sys.exit("no handshake arrived")
        print(f"handshake from {target}; sending frames back to {target}:{PORT}")

    sender = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    start = time.monotonic()
    sent = 0
    while time.monotonic() - start < args.seconds:
        due = start + sent / 60.0
        now = time.monotonic()
        if due > now:
            time.sleep(due - now)
        sender.sendto(frames[sent % len(frames)].encode("utf-8"), (target, PORT))
        sent += 1
    print(f"sent {sent} frames in {args.seconds:.0f} s")


if __name__ == "__main__":
    main()
