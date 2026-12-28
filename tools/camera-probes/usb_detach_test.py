import usb.core, usb.util, traceback
dev = usb.core.find(idVendor=0x0ac8, idProduct=0x3420)
try:
    print("has kernel driver", dev.is_kernel_driver_active(0))
except Exception as e:
    print("is_kernel_driver_active:", repr(e))
try:
    usb.util.detach_kernel_driver(dev, 0); print("detach ok")
except Exception as e:
    print("detach failed:", repr(e))
try:
    usb.util.claim_interface(dev, 0); print("claim ok")
    r = dev.ctrl_transfer(0xA1, 0x86, 0x0200, 0x0300, 2)
    print("brightness INFO", bytes(r).hex())
except Exception as e:
    print("claim/ctrl failed:", repr(e)); traceback.print_exc(limit=1)
