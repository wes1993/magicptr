/*
 * magicptr's keyboard and mouse on the box, as real kernel devices.
 *
 * Android TV's launcher opens a focused card only on the click a physical mouse produces; an
 * event injected through the framework (injectInputEvent) is not a click to it, so the pointer
 * never opens cards. A uinput device is a real device to the box, so this program creates one
 * and writes the events there instead.
 *
 * Reads one command per line on stdin:
 *   hover X Y      mouse pointer hovering at X, Y
 *   leave          the pointer is gone
 *   down X Y       primary button down
 *   move X Y       while the button is down
 *   up X Y         primary button released
 *   scroll X Y V   wheel at X, Y: V notches, positive is up
 *   key CODE       press and release an Android key code
 *
 * Needs root for /dev/uinput. Coordinates are absolute, like the Magic Remote's own.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <linux/input.h>
#include <linux/uinput.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define WIDTH 1920
#define HEIGHT 1080

static int mouse = -1, keyboard = -1;

static void emit(int fd, int type, int code, int value) {
    struct input_event ev;
    memset(&ev, 0, sizeof(ev));
    ev.type = type;
    ev.code = code;
    ev.value = value;
    if (write(fd, &ev, sizeof(ev)) != sizeof(ev)) {
        perror("write");
    }
}

static void sync_now(int fd) { emit(fd, EV_SYN, SYN_REPORT, 0); }

static int open_device(const char *name, unsigned short product, int pointer, int buttons, int keys) {
    int fd = open("/dev/uinput", O_WRONLY | O_NONBLOCK);
    if (fd < 0) {
        perror("/dev/uinput");
        return -1;
    }
    if (pointer) {
        ioctl(fd, UI_SET_EVBIT, EV_ABS);
        ioctl(fd, UI_SET_ABSBIT, ABS_X);
        ioctl(fd, UI_SET_ABSBIT, ABS_Y);
        ioctl(fd, UI_SET_EVBIT, EV_KEY);
        ioctl(fd, UI_SET_KEYBIT, BTN_LEFT);
        ioctl(fd, UI_SET_EVBIT, EV_REL);
        ioctl(fd, UI_SET_RELBIT, REL_WHEEL);
    }
    if (buttons) {
        ioctl(fd, UI_SET_EVBIT, EV_KEY);
        ioctl(fd, UI_SET_KEYBIT, BTN_LEFT);
    }
    if (keys) {
        ioctl(fd, UI_SET_EVBIT, EV_KEY);
        for (int code = 1; code < 128; code++) {
            ioctl(fd, UI_SET_KEYBIT, code);
        }
        for (int code = 128; code < BTN_MISC; code++) {
            ioctl(fd, UI_SET_KEYBIT, code);
        }
        ioctl(fd, UI_SET_KEYBIT, KEY_OK);
    }

    struct uinput_setup setup;
    memset(&setup, 0, sizeof(setup));
    snprintf(setup.name, UINPUT_MAX_NAME_SIZE, "%s", name);
    setup.id.bustype = BUS_USB;
    setup.id.vendor = 0x1209;
    setup.id.product = product;
    setup.id.version = 1;
    if (pointer) {
        struct uinput_abs_setup x = {.code = ABS_X, .absinfo = {.minimum = 0, .maximum = WIDTH - 1}};
        struct uinput_abs_setup y = {.code = ABS_Y, .absinfo = {.minimum = 0, .maximum = HEIGHT - 1}};
        ioctl(fd, UI_ABS_SETUP, &x);
        ioctl(fd, UI_ABS_SETUP, &y);
    }
    if (ioctl(fd, UI_DEV_SETUP, &setup) < 0) {
        perror("UI_DEV_SETUP");
        close(fd);
        return -1;
    }
    if (ioctl(fd, UI_DEV_CREATE) < 0) {
        perror("UI_DEV_CREATE");
        close(fd);
        return -1;
    }
    return fd;
}

static void move_to(int x, int y) {
    if (x < 0) x = 0;
    if (y < 0) y = 0;
    if (x >= WIDTH) x = WIDTH - 1;
    if (y >= HEIGHT) y = HEIGHT - 1;
    emit(mouse, EV_ABS, ABS_X, x);
    emit(mouse, EV_ABS, ABS_Y, y);
    sync_now(mouse);
}

/**
 * Android keycodes (what the rest of magicptr speaks) to Linux input codes (what uinput takes).
 * Zero means the key is not mapped: nothing is sent.
 */
static int linux_key(int android) {
    switch (android) {
        case 3: return KEY_HOME;         /* KEYCODE_HOME */
        case 4: return KEY_BACK;         /* KEYCODE_BACK */
        case 19: return KEY_UP;          /* KEYCODE_DPAD_UP */
        case 20: return KEY_DOWN;        /* KEYCODE_DPAD_DOWN */
        case 21: return KEY_LEFT;        /* KEYCODE_DPAD_LEFT */
        case 22: return KEY_RIGHT;       /* KEYCODE_DPAD_RIGHT */
        case 23: return KEY_ENTER;       /* KEYCODE_DPAD_CENTER */
        case 66: return KEY_ENTER;       /* KEYCODE_ENTER */
        case 67: return KEY_BACKSPACE;   /* KEYCODE_DEL */
        case 82: return KEY_MENU;        /* KEYCODE_MENU */
        case 85: return KEY_PLAYPAUSE;   /* KEYCODE_MEDIA_PLAY_PAUSE */
        default: return 0;
    }
}

int main(void) {
    mouse = open_device("MagicPtr Mouse", 0x4d52, 1, 1, 0);
    if (mouse < 0) {
        return 1;
    }
    keyboard = open_device("MagicPtr Keyboard", 0x4d53, 0, 0, 1);
    if (keyboard < 0) {
        return 1;
    }
    printf("ready\n");
    fflush(stdout);

    char line[256];
    while (fgets(line, sizeof(line), stdin)) {
        char word[16];
        float x = 0, y = 0, v = 0;
        int code = 0;
        if (sscanf(line, "%15s %f %f %f", word, &x, &y, &v) < 1) {
            continue;
        }
        if (!strcmp(word, "hover") || !strcmp(word, "down") || !strcmp(word, "move") || !strcmp(word, "up")) {
            move_to((int) x, (int) y);
            if (!strcmp(word, "down")) {
                emit(mouse, EV_KEY, BTN_LEFT, 1);
                sync_now(mouse);
            } else if (!strcmp(word, "up")) {
                emit(mouse, EV_KEY, BTN_LEFT, 0);
                sync_now(mouse);
            }
        } else if (!strcmp(word, "scroll")) {
            emit(mouse, EV_REL, REL_WHEEL, (int) v);
            sync_now(mouse);
        } else if (!strcmp(word, "leave")) {
            /* Nothing to do: the box draws its own pointer. */
        } else if (!strcmp(word, "key")) {
            code = linux_key((int) x);
            if (code == 0) {
                continue;
            }
            emit(keyboard, EV_KEY, code, 1);
            sync_now(keyboard);
            emit(keyboard, EV_KEY, code, 0);
            sync_now(keyboard);
        }
    }
    return 0;
}
