#include <stdio.h>
#include <string.h>
#include <libusb.h>

static int ctrl(libusb_device_handle *h, const char *label, uint8_t bm, uint8_t br, uint16_t wv, uint16_t wi, int n) {
    unsigned char buf[64]; memset(buf, 0, sizeof buf);
    int r = libusb_control_transfer(h, bm, br, wv, wi, buf, n, 1000);
    printf("%-34s -> %d", label, r);
    if (r > 0) { printf(" :"); for (int i = 0; i < r && i < 16; i++) printf(" %02x", buf[i]); }
    printf("\n");
    return r;
}
int main() {
    libusb_context *ctx = NULL;
    libusb_init(&ctx);
    libusb_set_debug(ctx, 0);
    libusb_device **list; ssize_t cnt = libusb_get_device_list(ctx, &list);
    libusb_device *dev = NULL;
    for (ssize_t i = 0; i < cnt; i++) {
        struct libusb_device_descriptor d;
        if (libusb_get_device_descriptor(list[i], &d) == 0 && d.idVendor == 0x0ac8 && d.idProduct == 0x3420) { dev = list[i]; break; }
    }
    if (!dev) { printf("device not found\n"); return 1; }
    libusb_device_handle *h = NULL;
    int r = libusb_open(dev, &h);
    printf("libusb_open: %d (%s)\n", r, libusb_error_name(r));
    if (r != 0) return 1;
    for (int i = 0; i < 2; i++) { int k = libusb_kernel_driver_active(h, i); printf("kernel_driver_active(%d)=%d\n", i, k); }
    ctrl(h, "GET_DESCRIPTOR", 0x80, 0x06, 0x0100, 0x0000, 18);
    ctrl(h, "PU3 bright GET_INFO (cs)", 0xA1, 0x86, 0x0200, 0x0300, 1);
    ctrl(h, "PU3 bright GET_INFO (unit?)", 0xA1, 0x86, 0x0302, 0x0000, 1);
    ctrl(h, "PU3 bright GET_LEN", 0xA1, 0x85, 0x0200, 0x0300, 2);
    ctrl(h, "PU3 bright GET_CUR", 0xA1, 0x81, 0x0200, 0x0300, 2);
    ctrl(h, "PU3 bright GET_MIN", 0xA1, 0x82, 0x0200, 0x0300, 2);
    ctrl(h, "PU3 bright GET_MAX", 0xA1, 0x83, 0x0200, 0x0300, 2);
    ctrl(h, "PU3 bright GET_RES", 0xA1, 0x84, 0x0200, 0x0300, 2);
    ctrl(h, "PU3 bright GET_DEF", 0xA1, 0x87, 0x0200, 0x0300, 2);
    ctrl(h, "PU3 contrast GET_CUR", 0xA1, 0x81, 0x0300, 0x0300, 2);
    ctrl(h, "PU3 gain GET_CUR", 0xA1, 0x81, 0x0400, 0x0300, 2);
    ctrl(h, "PU3 powerline GET_CUR", 0xA1, 0x81, 0x0500, 0x0300, 1);
    ctrl(h, "PU3 wb_temp GET_CUR", 0xA1, 0x81, 0x0A00, 0x0300, 2);
    ctrl(h, "PU3 wb_temp_auto GET_CUR", 0xA1, 0x81, 0x0F00, 0x0300, 1);
    ctrl(h, "XU2 cs1 GET_INFO", 0xA1, 0x86, 0x0100, 0x0200, 1);
    ctrl(h, "XU2 cs1 GET_LEN", 0xA1, 0x85, 0x0100, 0x0200, 2);
    ctrl(h, "XU2 cs1 GET_CUR", 0xA1, 0x81, 0x0100, 0x0200, 8);
    ctrl(h, "XU6 cs1 GET_INFO", 0xA1, 0x86, 0x0100, 0x0600, 1);
    ctrl(h, "XU6 cs1 GET_LEN", 0xA1, 0x85, 0x0100, 0x0600, 2);
    libusb_close(h);
    libusb_free_device_list(list, 1);
    libusb_exit(ctx);
    return 0;
}
