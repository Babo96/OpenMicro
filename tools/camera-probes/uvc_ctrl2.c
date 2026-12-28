#include <stdio.h>
#include <string.h>
#include <libusb.h>

static int ctrl(libusb_device_handle *h, uint8_t bm, uint8_t br, uint16_t wv, uint16_t wi, unsigned char *buf, int n) {
    return libusb_control_transfer(h, bm, br, wv, wi, buf, n, 1000);
}
static void dump(int v) { printf("%d", v); }
static void show(libusb_device_handle *h, const char *name, uint8_t unit, uint8_t cs) {
    uint16_t wv = (uint16_t)cs << 8, wi = (uint16_t)(unit << 8);
    unsigned char info = 0; int r = ctrl(h, 0xA1, 0x86, wv, wi, &info, 1);
    printf("%-28s unit %d cs 0x%02x: ", name, unit, cs);
    if (r <= 0) { printf("INFO err %d (%s)\n", r, libusb_error_name(r)); return; }
    printf("info=0x%02x len=%d", info, info & 0x07);
    unsigned char u16[16]; memset(u16,0,sizeof u16);
    int len = ctrl(h, 0xA1, 0x85, wv, wi, u16, 2);
    int l = (len == 2) ? (u16[0] | (u16[1] << 8)) : 2;
    printf(" wLen=%d", l);
    struct { const char *nm; uint8_t req; } qs[] = {{"cur",0x81},{"min",0x82},{"max",0x83},{"res",0x84},{"def",0x87}};
    for (int i = 0; i < 5; i++) {
        unsigned char b[16]; memset(b,0,sizeof b);
        int rr = ctrl(h, 0xA1, qs[i].req, wv, wi, b, l > 16 ? 16 : l);
        printf(" %s=", qs[i].nm);
        if (rr < 0) printf("err%d", rr);
        else {
            printf("0x");
            for (int k = rr - 1; k >= 0; k--) printf("%02x", b[k]);
            if (rr == 1) printf("(%u)", b[0]);
            if (rr == 2) printf("(%u)", b[0] | (b[1] << 8));
        }
    }
    printf("\n");
}
int main() {
    libusb_context *ctx; libusb_init(&ctx);
    libusb_device **list; ssize_t cnt = libusb_get_device_list(ctx, &list);
    libusb_device_handle *h = NULL;
    for (ssize_t i = 0; i < cnt; i++) {
        struct libusb_device_descriptor d;
        if (libusb_get_device_descriptor(list[i], &d) == 0 && d.idVendor == 0x0ac8 && d.idProduct == 0x3420) { libusb_open(list[i], &h); break; }
    }
    if (!h) { printf("no device\n"); return 1; }
    const char *pu[] = {"BACKLIGHT_COMP","BRIGHTNESS","CONTRAST","GAIN","POWER_LINE_FREQ","HUE","SATURATION","SHARPNESS","GAMMA","WB_TEMP","WB_COMPONENT","DIGITAL_MULTIPLIER","DIGITAL_MULTIPLIER_LIMIT","HUE_AUTO","WB_TEMP_AUTO","WB_COMPONENT_AUTO"};
    printf("== Processing Unit 3 ==\n");
    for (int cs = 1; cs <= 16; cs++) show(h, pu[cs-1], 3, cs);
    printf("== Processing Unit 3 extra selectors 17..16 ==\n");
    const char *ct[] = {"EXPOSURE_TIME_ABS","EXPOSURE_TIME_REL","FOCUS_ABS","FOCUS_REL","FOCUS_AUTO","IRIS_ABS","IRIS_REL","ZOOM_ABS","ZOOM_REL","ZOOM_CONT","PAN_TILT_ABS","PAN_TILT_REL","PAN_TILT_CONT","ROLL_ABS","ROLL_REL","ROLL_CONT","FOCUS_SIMPLE","WINDOW","REGION_OF_INTEREST"};
    printf("== Camera Terminal 1 ==\n");
    for (int cs = 1; cs <= 19; cs++) show(h, ct[cs-1], 1, cs);
    printf("== XU unit 2 ==\n");
    for (int cs = 1; cs <= 8; cs++) { char nm[32]; snprintf(nm, sizeof nm, "XU2_CS%d", cs); show(h, nm, 2, cs); }
    printf("== XU unit 6 ==\n");
    for (int cs = 1; cs <= 8; cs++) { char nm[32]; snprintf(nm, sizeof nm, "XU6_CS%d", cs); show(h, nm, 6, cs); }
    libusb_close(h); libusb_free_device_list(list, 1); libusb_exit(ctx);
    return 0;
}
