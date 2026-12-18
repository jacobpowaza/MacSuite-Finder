"""Capture the top matching Finder window on the test display only."""
from ctypes import CDLL, POINTER, byref, c_int, c_uint, c_ulong, c_void_p
import subprocess
import sys

x = CDLL("libX11.so.6")
x.XOpenDisplay.restype = c_void_p
display = c_void_p(x.XOpenDisplay(None))
if not display:
    sys.exit("Cannot open display")
x.XDefaultRootWindow.argtypes = [c_void_p]
x.XDefaultRootWindow.restype = c_ulong
root = c_ulong(x.XDefaultRootWindow(display))
parent, ancestor = c_ulong(), c_ulong()
children = POINTER(c_ulong)()
count = c_uint()
if not x.XQueryTree(display, root, byref(ancestor), byref(parent), byref(children), byref(count)):
    sys.exit("Cannot enumerate fixture windows")
for window in reversed(children[:count.value]):
    props = subprocess.check_output(["xprop", "-id", str(window), "WM_CLASS", "_NET_WM_NAME"], text=True)
    if '"dev.macsuite.Finder"' not in props or sys.argv[1] not in props.splitlines()[-1]:
        continue
    subprocess.run(["import", "-silent", "-window", str(window), sys.argv[2]], check=True)
    break
else:
    sys.exit("No matching MacSuite Files window")
