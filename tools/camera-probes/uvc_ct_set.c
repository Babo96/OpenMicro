#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <libusb.h>
int main(int argc, char **argv) {
    if (argc < 3) { printf("usage: unit cs [val]\n"); return 1; }
    int unit = atoi(argv[1]), cs = atoi(argv[2]);
    libusb_context *ctx; libusb_init(&ctx);
    libusb_device **list; ssize_t cnt = libusb_get_device_list(ctx, &list);
    libusb_device_handle *h = NULL;
    for (ssize_t i = 0; i < cnt; i++) { struct libusb_device_descriptor d; if (libusb_get_device_descriptor(list[i], &d) == 0 && d.idVendor == 0x0ac8 && d.idProduct == 0x3420) { libusb_open(list[i], &h); break; } }
    if (!h) return 1;
    unsigned char b[8] = {0}; uint16_t wv = cs << 8, wi = unit << 8;
    int r = libusb_control_transfer(h, 0xA1, 0x85, wv, wi, b, 2, 1000);
    int len = (r == 2) ? (b[0] | (b[1] << 8)) : 2;
    printf("GET_LEN r=%d len=%d\n", r, len);
    r = libusb_control_transfer(h, 0xA1, 0x81, wv, wi, b, len > 8 ? 8 : len, 1000);
    printf("GET_CUR r=%d bytes=%02x %02x %02x %02x\n", r, b[0], b[1], b[2], b[3]);
    if (argc >= 4) {
        int val = atoi(argv[3]); b[0] = val & 0xff; b[1] = (val >> 8) & 0xff;
        r = libusb_control_transfer(h, 0x21, 0x01, wv, wi, b, len > 8 ? 8 : len, 1000);
        printf("SET_CUR %d r=%d (%s)\n", val, r, libusb_error_name(r));
        memset(b, 0, sizeof b);
        r = libusb_control_transfer(h, 0xA1, 0x81, wv, wi, b, len > 8 ? 8 : len, 1000);
        printf("GET_CUR after r=%d bytes=%02x %02x\n", r, b[0], b[1]);
    }
    libusb_close(h); libusb_free_device_list(list, 1); libusb_exit(ctx);
    return 0;
}
