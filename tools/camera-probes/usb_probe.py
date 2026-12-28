import usb.core, usb.util, sys, struct
dev = usb.core.find(idVendor=0x0ac8, idProduct=0x3420)
print("device:", dev)
if dev is not None:
    print("bus", dev.bus, "addr", dev.address, "speed", dev.speed, "bcdUSB", hex(dev.bcdUSB), "bcdDevice", hex(dev.bcdDevice), "class", dev.bDeviceClass, dev.bDeviceSubClass, dev.bDeviceProtocol)
    try:
        print("manufacturer:", dev.manufacturer, "product:", dev.product, "serial:", dev.serial_number)
    except Exception as e:
        print("string err", e)
    cfg = dev.get_active_configuration()
    print("config", cfg.bConfigurationValue, "numInterfaces", cfg.bNumInterfaces)
    for intf in cfg:
        print(" interface", intf.bInterfaceNumber, "alt", intf.alternateSetting, "class", hex(intf.bInterfaceClass), "subclass", intf.bInterfaceSubClass, "protocol", intf.bInterfaceProtocol, "endpoints", len(intf))
        for ep in intf:
            print("   ep", hex(ep.bEndpointAddress), "attr", hex(ep.bmAttributes), "maxpkt", ep.wMaxPacketSize, "interval", ep.bInterval)
    try:
        dev.set_configuration()
    except Exception as e:
        print("set_configuration:", repr(e))
    try:
        # GET_DESCRIPTOR for class-specific VC header (CS_INTERFACE)
        # claim interface 0
        usb.util.claim_interface(dev, 0)
        print("claimed interface 0 OK")
        usb.util.release_interface(dev, 0)
    except Exception as e:
        print("claim failed:", repr(e))
