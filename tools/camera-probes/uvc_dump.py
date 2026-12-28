import usb.core, usb.util, struct, sys
dev = usb.core.find(idVendor=0x0ac8, idProduct=0x3420)
raw = bytes(dev.ctrl_transfer(0x80, 6, 0x0200, 0, 0x2c2))
open('uvc_config.bin','wb').write(raw)
off = 0
iface = None
alt = None
while off < len(raw):
    ln, dt = raw[off], raw[off+1]
    d = raw[off:off+ln]
    if dt == 2: print('CONFIG total', struct.unpack_from('<H', d, 2)[0], 'interfaces', d[4])
    elif dt == 4:
        iface, alt, neps = d[2], d[3], d[4]
        print(f'INTERFACE {iface} alt {alt} eps {neps} class {d[5]:02x}/{d[6]:02x}/{d[7]:02x}')
    elif dt == 5:
        addr, attr = d[2], d[3]
        mps, iv = struct.unpack_from('<HB', d, 4)
        print(f'  ENDPOINT 0x{addr:02x} attr 0x{attr:02x} maxpkt {mps} interval {iv}')
    elif dt == 0x24:  # CS_INTERFACE
        sub = d[2]
        if iface == 0:
            names={1:'VC_HEADER',2:'INPUT_TERMINAL',3:'OUTPUT_TERMINAL',4:'SELECTOR_UNIT',5:'PROCESSING_UNIT',6:'EXTENSION_UNIT',7:'ENCODING_UNIT'}
            print(f'  CS {names.get(sub,hex(sub))} len {ln} bytes {d.hex()}')
            if sub == 2:
                termid, termtype, assoc = struct.unpack_from('<HBH', d, 3)
                print(f'    terminal id {termid} type {termtype} assoc {assoc} iTerminal {d[8]}')
                # For camera terminal: controls at offset 9? input terminal has bNrControls at 8? Let's leave raw
            if sub == 5:
                pu, src = struct.unpack_from('<BB', d, 3)
                print(f'    PU id {pu} src {src} bmControls 32bit? {d[7:11].hex()}')
            if sub == 6:
                eu, guid = d[3], d[4:20]
                print(f'    XU id {eu} guid {guid.hex()} nControls {d[20]} bmControls {d[21:21+d[19]].hex()}')
        else:
            names={1:'VS_INPUT_HEADER',2:'VS_OUTPUT_HEADER',3:'VS_STILL_IMAGE_FRAME',4:'VS_FORMAT_UNCOMPRESSED',5:'VS_FRAME_UNCOMPRESSED',6:'VS_FORMAT_MJPEG',7:'VS_FRAME_MJPEG',0x0a:'VS_FORMAT_MPEG2TS',0x0c:'VS_FORMAT_DV',0x0d:'VS_COLORFORMAT',0x10:'VS_FORMAT_FRAME_BASED',0x11:'VS_FRAME_FRAME_BASED',0x12:'VS_FORMAT_STREAM_BASED',0x13:'VS_FORMAT_H264',0x14:'VS_FRAME_H264',0x16:'VS_FORMAT_VP8',0x17:'VS_FRAME_VP8'}
            print(f'  CS {names.get(sub,hex(sub))} len {ln} bytes {d.hex()}')
            if sub == 1:
                print(f'    numFormats {d[3]} ep 0x{d[6]:02x}')
            elif sub in (4,6,0x10,0x13):
                n = d[5] if sub != 0x13 else d[5]
                fourcc = d[5:9] if sub in (4,6) else d[5:9]
                print(f'    bFormatIndex {d[3]} bNumFrameDescriptors {d[4]} guid/fourcc {d[5:9]} bits {d[9] if sub in (4,0x10) else "-"}')
            elif sub in (5,7,0x11,0x14):
                idx, cap = d[3], d[4]
                if sub in (5,7):
                    w,h = struct.unpack_from('<HH', d, 5)
                    minf,maxf = struct.unpack_from('<II', d, 21) if sub==7 else struct.unpack_from('<II', d, 9)
                    maxframe = struct.unpack_from('<I', d, 17 if sub==5 else 25)[0]
                    print(f'    frame {idx} {w}x{h} maxframe {maxframe} minfps {minf} maxfps {maxf}')
                else:
                    w,h = struct.unpack_from('<HH', d, 5)
                    print(f'    frame {idx} {w}x{h} raw {d.hex()}')
    off += ln
    if ln == 0: break
