"""mouse.py "ms:dx:dy ...": creates a uinput mouse, then moves it by dx, dy at each time after start.
MOUSE_KEEP_SECS keeps the mouse around after the last move, 1 second by default."""
import fcntl, os, struct, sys, time

UI_SET_EVBIT, UI_SET_KEYBIT, UI_SET_RELBIT = 0x40045564, 0x40045565, 0x40045566
UI_DEV_CREATE, UI_DEV_DESTROY = 0x5501, 0x5502
EV_SYN, EV_KEY, EV_REL = 0, 1, 2
REL_X, REL_Y, BTN_LEFT = 0, 1, 0x110

fd = os.open("/dev/uinput", os.O_WRONLY | os.O_NONBLOCK)
for bit in (EV_KEY, EV_REL):
    fcntl.ioctl(fd, UI_SET_EVBIT, bit)
fcntl.ioctl(fd, UI_SET_KEYBIT, BTN_LEFT)
for rel in (REL_X, REL_Y):
    fcntl.ioctl(fd, UI_SET_RELBIT, rel)
os.write(fd, struct.pack("80sHHHHi", b"test mouse", 3, 1, 1, 1, 0) + bytes(4 * 64 * 4))
fcntl.ioctl(fd, UI_DEV_CREATE)

def emit(kind, code, value):
    now = time.time()
    os.write(fd, struct.pack("qqHHi", int(now), int(now % 1 * 1e6), kind, code, value))

start = time.monotonic()
for step in sys.argv[1].split():
    at, dx, dy = map(int, step.split(":"))
    time.sleep(max(0, start + at / 1000 - time.monotonic()))
    emit(EV_REL, REL_X, dx)
    emit(EV_REL, REL_Y, dy)
    emit(EV_SYN, 0, 0)
    print(f"moved {dx} {dy} at {at}", flush=True)
time.sleep(float(os.environ.get("MOUSE_KEEP_SECS", "1")))
fcntl.ioctl(fd, UI_DEV_DESTROY)
