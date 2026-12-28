#include <stdio.h>
#include <string.h>
#include <libusb.h>
static int get(libusb_device_handle *h, uint16_t wv, uint16_t wi, unsigned char *b, int n) { return libusb_control_transfer(h, 0xA1, 0x81, wv, wi, b, n, 1000); }
static int set(libusb_device_handle *h, uint16_t wv, uint16_t wi, unsigned char *b, int n) { return libusb_control_transfer(h, 0x21, 0x01, wv, wi, b, n, 1000); }
int main() {
    libusb_context *ctx; libusb_init(&ctx);
    libusb_device **list; ssize_t cnt = libusb_get_device_list(ctx, &list);
    libusb_device_handle *h = NULL;
    for (ssize_t i = 0; i < cnt; i++) { struct libusb_device_descriptor d; if (libusb_get_device_descriptor(list[i], &d) == 0 && d.idVendor == 0x0ac8 && d.idProduct == 0x3420) { libusb_open(list[i], &h); break; } }
    if (!h) { printf("no dev\n"); return 1; }
    unsigned char b[2];
    get(h, 0x0200, 0x0300, b, 2); printf("brightness cur: %d\n", b[0] | (b[1] << 8));
    unsigned char v[2] = {60, 0}; int r = set(h, 0x0200, 0x0300, v, 2); printf("set 60 -> %d (%s)\n", r, libusb_error_name(r));
    get(h, 0x0200, 0x0300, b, 2); printf("brightness readback: %d\n", b[0] | (b[1] << 8));
    unsigned char v2[2] = {50, 0}; set(h, 0x0200, 0x0300, v2, 2);
    get(h, 0x0200, 0x0300, b, 2); printf("restored: %d\n", b[0] | (b[1] << 8));
    unsigned char pl[2]; get(h, 0x0500, 0x0300, pl, 2); printf("powerline cur: %d\n", pl[0] | (pl[1]<<8));
    unsigned char pl2[2] = {2, 0}; r = set(h, 0x0500, 0x0300, pl2, 2); printf("set powerline 2 -> %d (%s)\n", r, libusb_error_name(r));
    get(h, 0x0500, 0x0300, pl, 2); printf("powerline readback: %d\n", pl[0] | (pl[1]<<8));
    unsigned char pl3[2] = {1, 0}; set(h, 0x0500, 0x0300, pl3, 2);
    unsigned char ct[2]; get(h, 0x0200, 0x0100, ct, 2); printf("CT exposure_rel cur: %d\n", ct[0] | (ct[1]<<8));
    get(h, 0x0400, 0x0100, ct, 2); printf("CT focus_rel cur: %d\n", ct[0] | (ct[1]<<8));
    get(h, 0x0500, 0x0100, ct, 2); printf("CT focus_auto cur: %d\n", ct[0] | (ct[1]<<8));
    libusb_close(h); libusb_free_device_list(list, 1); libusb_exit(ctx);
    return 0;
}
