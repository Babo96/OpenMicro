import Foundation
import IOKit
import IOUSBHost

func req(_ dev: IOUSBHostDevice, _ label: String, _ bm: UInt8, _ br: UInt8, _ wv: UInt16, _ wi: UInt16, _ n: Int) {
    let data = NSMutableData(length: n)!
    do {
        var sent: Int = 0
        try dev.sendDeviceRequest(IOUSBDeviceRequest(bmRequestType: bm, bRequest: br, wValue: wv, wIndex: wi, wLength: UInt16(n)), data: data, bytesTransferred: &sent)
        let bytes = [UInt8](UnsafeBufferPointer(start: data.bytes.bindMemory(to: UInt8.self, capacity: n), count: n))
        print(label, "ok sent=\(sent)", bytes.map { String(format: "%02x", $0) }.joined())
    } catch {
        print(label, "err", (error as NSError).localizedDescription)
    }
}

func main() {
    let match = IOServiceMatching("IOUSBHostDevice") as! NSMutableDictionary
    match["idVendor"] = 0x0ac8
    match["idProduct"] = 0x3420
    let service = IOServiceGetMatchingService(kIOMainPortDefault, match as CFDictionary)
    print("service:", service)
    if service != 0 {
        let optionSets: [IOUSBHostObjectInitOptions] = [[], .deviceSeize]
        for opts in optionSets {
            do {
                let dev = try IOUSBHostDevice(__ioService: service, options: opts, queue: nil, interestHandler: nil)
                print("opened with options \(opts.rawValue)")
                req(dev, "GET_DESCRIPTOR", 0x80, 0x06, 0x0100, 0x0000, 18)
                req(dev, "PU3 bright GET_INFO wV=cs", 0xA1, 0x86, 0x0200, 0x0300, 1)
                req(dev, "PU3 bright GET_INFO wV=unit", 0xA1, 0x86, 0x0302, 0x0000, 1)
                req(dev, "PU3 bright GET_LEN", 0xA1, 0x85, 0x0200, 0x0300, 2)
                req(dev, "PU3 bright GET_CUR", 0xA1, 0x81, 0x0200, 0x0300, 2)
                req(dev, "PU3 bright GET_MIN", 0xA1, 0x82, 0x0200, 0x0300, 2)
                req(dev, "PU3 bright GET_MAX", 0xA1, 0x83, 0x0200, 0x0300, 2)
                req(dev, "PU3 bright GET_RES", 0xA1, 0x84, 0x0200, 0x0300, 2)
                req(dev, "PU3 bright GET_DEF", 0xA1, 0x87, 0x0200, 0x0300, 2)
                dev.destroy()
                return
            } catch {
                print("open failed options \(opts.rawValue):", (error as NSError).localizedDescription)
            }
        }
    }
}
main()
