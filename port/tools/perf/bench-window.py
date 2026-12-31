#!/usr/bin/env python3
# port/tools/perf/bench-window.swift for X11, used by port/tools/perf/bench on Linux:
#   <bin> wait <pid> <timeout s>: prints the epoch time (s) at which <pid> first owns a mapped window, exit 1 on timeout.
#   <bin> quit <pid>: asks that window to close (WM_DELETE_WINDOW), as its close button does.
import sys
import time
from ctypes import CDLL, CFUNCTYPE, POINTER, Structure, Union, byref, c_int, c_long, c_uint, c_ulong, c_void_p

x11 = CDLL('libX11.so.6')
x11.XOpenDisplay.restype = c_void_p
x11.XInternAtom.restype = c_ulong
x11.XDefaultRootWindow.restype = c_ulong


class Attributes(Structure):
    _fields_ = [('x', c_int), ('y', c_int), ('width', c_int), ('height', c_int), ('border_width', c_int), ('depth', c_int),
                ('visual', c_void_p), ('root', c_ulong), ('window_class', c_int), ('bit_gravity', c_int), ('win_gravity', c_int),
                ('backing_store', c_int), ('backing_planes', c_ulong), ('backing_pixel', c_ulong), ('save_under', c_int),
                ('colormap', c_ulong), ('map_installed', c_int), ('map_state', c_int), ('all_event_masks', c_long),
                ('your_event_mask', c_long), ('do_not_propagate_mask', c_long), ('override_redirect', c_int), ('screen', c_void_p)]


class ClientMessage(Structure):
    _fields_ = [('type', c_int), ('serial', c_ulong), ('send_event', c_int), ('display', c_void_p), ('window', c_ulong),
                ('message_type', c_ulong), ('format', c_int), ('data', c_long * 5)]


class Event(Union):
    _fields_ = [('client', ClientMessage), ('pad', c_long * 24)]


CLIENT_MESSAGE, CARDINAL, IS_VIEWABLE = 33, 6, 2

# Xlib's own handler exits on BadWindow: a window can close between the query of the tree and the read of its attributes.
ignore_error = CFUNCTYPE(c_int, c_void_p, c_void_p)(lambda display, error: 0)
x11.XSetErrorHandler(ignore_error)
display = c_void_p(x11.XOpenDisplay(None))
if not display:
    sys.exit('bench-window: no X11 display')


def atom(name):
    return c_ulong(x11.XInternAtom(display, name, 0))


def windows(parent):
    root, above, children, count = c_ulong(), c_ulong(), POINTER(c_ulong)(), c_uint()
    if not x11.XQueryTree(display, c_ulong(parent), byref(root), byref(above), byref(children), byref(count)):
        return
    found = children[:count.value]
    if found:
        x11.XFree(children)
    for window in found:
        yield window
        yield from windows(window)


def owner(window):
    kind, size, count, left, data = c_ulong(), c_int(), c_ulong(), c_ulong(), POINTER(c_ulong)()
    x11.XGetWindowProperty(display, c_ulong(window), atom(b'_NET_WM_PID'), c_long(0), c_long(1), 0, c_ulong(CARDINAL),
                           byref(kind), byref(size), byref(count), byref(left), byref(data))
    pid = data[0] if count.value else None
    if data:
        x11.XFree(data)
    return pid


# Wider than 400 px: the workbench window, not a tooltip or a splash.
def shown_window(pid):
    for window in windows(x11.XDefaultRootWindow(display)):
        attributes = Attributes()
        if (x11.XGetWindowAttributes(display, c_ulong(window), byref(attributes)) and attributes.map_state == IS_VIEWABLE
                and attributes.width > 400 and owner(window) == pid):
            return window
    return None


command, pid = sys.argv[1], int(sys.argv[2])
if command == 'wait':
    deadline = time.time() + float(sys.argv[3])
    while shown_window(pid) is None:
        if time.time() > deadline:
            sys.exit(1)
        time.sleep(0.01)
    print(f'{time.time():.3f}')
elif command == 'quit':
    window = shown_window(pid)
    if window is None:
        sys.exit(f'bench-window: {pid} has no window to close')
    message = ClientMessage(type=CLIENT_MESSAGE, window=window, message_type=atom(b'WM_PROTOCOLS'), format=32)
    message.data[0] = atom(b'WM_DELETE_WINDOW').value
    x11.XSendEvent(display, c_ulong(window), 0, c_long(0), byref(Event(client=message)))
    x11.XSync(display, 0)
