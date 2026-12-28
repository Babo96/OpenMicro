#import <Foundation/Foundation.h>
#import <IOKit/IOKitLib.h>
#import <IOUSBHost/IOUSBHost.h>

static void req(IOUSBHostObject *obj, NSString *label, uint8_t bm, uint8_t br, uint16_t wv, uint16_t wi, int n) {
    NSMutableData *data = [NSMutableData dataWithLength:n];
    IOUSBDeviceRequest r = { bm, br, wv, wi, (uint16_t)n };
    NSError *err = nil;
    NSUInteger sent = 0;
    BOOL ok = [obj sendDeviceRequest:r data:data bytesTransferred:&sent completionTimeout:0.5 error:&err];
    if (ok) {
        NSMutableString *hex = [NSMutableString string];
        const uint8_t *b = data.bytes;
        for (int i = 0; i < n; i++) [hex appendFormat:@"%02x", b[i]];
        printf("%s ok sent=%lu %s\n", label.UTF8String, (unsigned long)sent, hex.UTF8String);
    } else {
        printf("%s ERR %s\n", label.UTF8String, err ? err.localizedDescription.UTF8String : "?");
    }
}

int main() {
    @autoreleasepool {
        io_iterator_t it = 0;
        CFMutableDictionaryRef md = IOServiceMatching("IOUSBHostInterface");
        int vid = 0x0ac8, pid = 0x3420;
        CFNumberRef nv = CFNumberCreate(kCFAllocatorDefault, kCFNumberIntType, &vid);
        CFNumberRef np = CFNumberCreate(kCFAllocatorDefault, kCFNumberIntType, &pid);
        
        CFRelease(nv); CFRelease(np);
        kern_return_t kr = IOServiceGetMatchingServices(kIOMainPortDefault, md, &it);
        io_service_t service;
        int count = 0;
        while ((service = IOIteratorNext(it)) != 0) {
            count++;
            uint32_t ifnum = 0xffffffff;
            CFTypeRef prop = IORegistryEntryCreateCFProperty(service, CFSTR("bInterfaceNumber"), kCFAllocatorDefault, 0);
            if (prop) { if (CFGetTypeID(prop) == CFNumberGetTypeID()) CFNumberGetValue(prop, kCFNumberSInt32Type, &ifnum); CFRelease(prop); }
            uint64_t devid = 0; IORegistryEntryGetRegistryEntryID(service, &devid); if (ifnum > 1) { IOObjectRelease(service); continue; } printf("found interface service %u bInterfaceNumber=%u\n", service, ifnum);
            NSError *err = nil;
            IOUSBHostInterface *intf = [[IOUSBHostInterface alloc] initWithIOService:service options:0 queue:nil error:&err interestHandler:nil];
            if (!intf) { printf("  open interface failed: %s\n", err ? err.localizedDescription.UTF8String : "?"); IOObjectRelease(service); continue; }
            printf("  opened interface user client OK\n");
            req(intf, @"GET_DESCRIPTOR", 0x80, 0x06, 0x0100, 0x0000, 18);
            req(intf, @"PU3 bright GET_INFO wV=cs", 0xA1, 0x86, 0x0200, 0x0300, 1);
            req(intf, @"PU3 bright GET_INFO wV=unit", 0xA1, 0x86, 0x0302, 0x0000, 1);
            req(intf, @"PU3 bright GET_LEN", 0xA1, 0x85, 0x0200, 0x0300, 2);
            req(intf, @"PU3 bright GET_CUR", 0xA1, 0x81, 0x0200, 0x0300, 2);
            req(intf, @"PU3 bright GET_MIN", 0xA1, 0x82, 0x0200, 0x0300, 2);
            req(intf, @"PU3 bright GET_MAX", 0xA1, 0x83, 0x0200, 0x0300, 2);
            req(intf, @"PU3 bright GET_RES", 0xA1, 0x84, 0x0200, 0x0300, 2);
            req(intf, @"PU3 bright GET_DEF", 0xA1, 0x87, 0x0200, 0x0300, 2);
            [intf destroy];
            IOObjectRelease(service);
            break;
        }
        printf("interfaces found: %d\n", count);
    }
    return 0;
}
