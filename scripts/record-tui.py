#!/usr/bin/env python3
"""Record PTY output and resize events for portable replay. Input is opt-in."""
import argparse
import base64
import errno
import json
import os
import pty
import select
import signal
import struct
import sys
import termios
import time
import tty
import fcntl


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', required=True)
    parser.add_argument('--cli-version', default='unrecorded')
    parser.add_argument('--record-input', action='store_true', help='also capture typed text; avoid secrets')
    parser.add_argument('command', nargs=argparse.REMAINDER)
    args = parser.parse_args()
    command = args.command[1:] if args.command[:1] == ['--'] else args.command
    if not command or not sys.stdin.isatty():
        parser.error('run from a terminal and supply -- <command> [args]')
    descriptor = os.open(args.output, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    started = time.monotonic()
    with os.fdopen(descriptor, 'w') as log:
        def event(kind, **fields):
            log.write(json.dumps(dict(type=kind, t_ms=round((time.monotonic() - started) * 1000), **fields)) + '\n')
            log.flush()

        event('metadata', schema=1, command=command, cli_version=args.cli_version,
              input_recorded=args.record_input, terminal_program=os.environ.get('TERM_PROGRAM', 'unknown'))
        pid, master = pty.fork()
        if pid == 0:
            os.execvp(command[0], command)
        original = termios.tcgetattr(sys.stdin)

        resize_pending = True

        def resized(*_):
            nonlocal resize_pending
            resize_pending = True

        def resize():
            size = os.get_terminal_size(sys.stdin.fileno())
            rows, cols = max(1, size.lines), max(1, size.columns)
            fcntl.ioctl(master, termios.TIOCSWINSZ, struct.pack('HHHH', rows, cols, 0, 0))
            event('resize', cols=cols, rows=rows)

        def write_all(fd, data):
            offset = 0
            while offset < len(data):
                offset += os.write(fd, data[offset:])

        previous_handler = signal.signal(signal.SIGWINCH, resized)
        try:
            tty.setraw(sys.stdin.fileno())
            while True:
                if resize_pending:
                    resize_pending = False
                    resize()
                readable, _, _ = select.select([master, sys.stdin], [], [], 0.25)
                if master in readable:
                    try:
                        data = os.read(master, 65536)
                    except OSError as error:
                        if error.errno == errno.EIO:
                            break
                        raise
                    if not data:
                        break
                    event('output', data_base64=base64.b64encode(data).decode('ascii'))
                    write_all(sys.stdout.fileno(), data)
                if sys.stdin in readable:
                    data = os.read(sys.stdin.fileno(), 65536)
                    if not data:
                        break
                    if args.record_input:
                        event('input', data_base64=base64.b64encode(data).decode('ascii'))
                    write_all(master, data)
        finally:
            termios.tcsetattr(sys.stdin, termios.TCSADRAIN, original)
            signal.signal(signal.SIGWINCH, previous_handler)
            os.close(master)
        _, status = os.waitpid(pid, 0)
        event('checkpoint', expected=None)
        code = os.waitstatus_to_exitcode(status)
        return code if code >= 0 else 128 - code


if __name__ == '__main__':
    raise SystemExit(main())
