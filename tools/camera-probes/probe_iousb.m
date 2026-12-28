#import <Foundation/Foundation.h>
#import <IOKit/IOKitLib.h>
#import <IOUSBHost/IOUSBHost.h>

static void req(IOUSBHostDevice *dev, NSString *label, uint8_t bm, uint8_t br, uint16_t wv, uint16_t wi, int n) {
    NSMutableData *data = [NSMutableData dataWithLength:n];
    IOUSBDeviceRequest r = { bm, br, wv, wi, (uint16_t)n };
    NSError *err = nil;
    NSUInteger sent = 0;
    BOOL ok = [dev sendDeviceRequest:r data:data bytesTransferred:&sent completionTimeout:0.5 error:&err];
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
        NSMutableDictionary *match = [[NSMutableDictionary alloc] init];
        match[@"idVendor"] = @(0x0ac8);
        match[@"idProduct"] = @(0x3420);
        CFMutableDictionaryRef md = CFBridgingRetain(match);
        io_service_t service = IOServiceGetMatchingService(kIOMainPortDefault, md);
        printf("service: %u\n", service);
        if (!service) return 1;
        NSArray *optsList = @[@0, @(IOUSBHostObjectInitOptionsDeviceSeize)];
        for (NSNumber *o in optsList) {
            NSError *err = nil;
            IOUSBHostDevice *dev = [[IOUSBHostDevice alloc] initWithIOService:service options:(IOUSBHostObjectInitOptions)o.unsignedIntegerValue queue:nil error:&err interestHandler:nil];
            if (!dev) { printf("open failed options %lu: %s\n", (unsigned long)o.unsignedIntegerValue, err ? err.localizedDescription.UTF8String : "?"); continue; }
            printf("opened with options %lu\n", (unsigned long)o.unsignedIntegerValue);
            req(dev, @"GET_DESCRIPTOR", 0x80, 0x06, 0x0100, 0x0000, 18);
            req(dev, @"PU3 bright GET_INFO wV=cs", 0xA1, 0x86, 0x0200, 0x0300, 1);
            req(dev, @"PU3 bright GET_INFO wV=unit", 0xA1, 0x86, 0x0302, 0x0000, 1);
            req(dev, @"PU3 bright GET_LEN", 0xA1, 0x85, 0x0200, 0x0300, 2);
            req(dev, @"PU3 bright GET_CUR", 0xA1, 0x81, 0x0200, 0x0300, 2);
            req(dev, @"PU3 bright GET_MIN", 0xA1, 0x82, 0x0200, 0x0300, 2);
            req(dev, @"PU3 bright GET_MAX", 0xA1, 0x83, 0x0200, 0x0300, 2);
            req(dev, @"PU3 bright GET_RES", 0xA1, 0x84, 0x0200, 0x0300, 2);
            req(dev, @"PU3 bright GET_DEF", 0xA1, 0x87, 0x0200, 0x0300, 2);
            [dev destroy];
            break;
        }
    }
    return 0;
}
