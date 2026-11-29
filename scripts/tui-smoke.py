#!/usr/bin/env python3
"""Interactive native-terminal fixture: q quits; other keys display raw bytes."""
import os
import select
import sys
import termios
import tty


def main():
    if not sys.stdin.isatty():
        raise SystemExit('run this fixture inside term')
    original = termios.tcgetattr(sys.stdin)
    prefix = '\x1b[?1049h\x1b[?2004h\x1b[?1002h\x1b[?1006h\x1b[?1004h\x1b[?25l'
    suffix = '\x1b[<u\x1b[?2026l\x1b[?25h\x1b[?1006l\x1b[?1002l\x1b[?1004l\x1b[?2004l\x1b[?1049l'
    try:
        tty.setraw(sys.stdin.fileno())
        sys.stdout.write(prefix + '\x1b[>1u')
        last = 'Press keys, drag the mouse, paste text, or resize. q exits.'
        while True:
            cols, rows = os.get_terminal_size()
            lines = [
                'Native TUI smoke fixture',
                f'{cols} columns x {rows} rows; cursor must stay hidden',
                '\x1b[1mBold\x1b[0m  \x1b[3mItalic\x1b[0m  \x1b[1;3mBoth\x1b[0m',
                '\x1b[38;2;255;90;90mTrue color\x1b[0m  CJK: 中文 日本語  Emoji: 🙂 ✅',
                '\x1b]8;;https://example.com\x1b\\Clickable link\x1b]8;;\x1b\\',
                last,
            ]
            sys.stdout.write('\x1b[?2026h\x1b[H\x1b[2J' + '\r\n'.join(lines) + '\x1b[?2026l')
            sys.stdout.flush()
            if select.select([sys.stdin], [], [], 0.25)[0]:
                data = os.read(sys.stdin.fileno(), 65536)
                if data == b'q' or data == b'\x03':
                    break
                last = 'Received: ' + data.hex(' ')
    finally:
        sys.stdout.write(suffix)
        sys.stdout.flush()
        termios.tcsetattr(sys.stdin, termios.TCSADRAIN, original)


if __name__ == '__main__':
    main()
