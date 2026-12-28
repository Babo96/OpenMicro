import usb.core
dev = usb.core.find(idVendor=0x0ac8, idProduct=0x3420)
combos = [
 ("std wV=0x0200 wI=0x0300", 0x0200, 0x0300),
 ("wV=0x0302 wI=0x0000", 0x0302, 0x0000),
 ("wV=0x0302 wI=0x0003", 0x0302, 0x0003),
 ("wV=0x0002 wI=0x0300", 0x0002, 0x0300),
 ("wV=0x0203 wI=0x0000", 0x0203, 0x0000),
 ("wV=0x0200 wI=0x0003", 0x0200, 0x0003),
]
for name, wv, wi in combos:
    for req in (0x86, 0x85, 0x81):
        try:
            r = dev.ctrl_transfer(0xA1, req, wv, wi, 2 if req!=0x81 else 2)
            print(name, hex(req), '->', bytes(r).hex())
        except Exception as e:
            print(name, hex(req), 'ERR', repr(e))
