#!/usr/bin/env python3
"""Gecikmeli TCP vekili: cut_proxy.py <dinleme> <hedef> <tek yön gecikme ms> <sayaç dosyası>

SIGUSR1 bütün bağlantıları koparır, SIGUSR2 onları dondurur (kapatmadan veri taşımaz).
"""
import asyncio
import signal
import sys

listen, dest, delay, counter = int(sys.argv[1]), int(sys.argv[2]), float(sys.argv[3]) / 1000, sys.argv[4]
links = set()
total = 0


class Link:
    def __init__(self):
        self.frozen = False
        self.writers = []


async def pump(link, reader, writer, count):
    global total
    loop = asyncio.get_running_loop()
    queue = asyncio.Queue(maxsize=256)

    async def send():
        while (item := await queue.get()) is not None:
            due, data = item
            await asyncio.sleep(max(0, due - loop.time()))
            if link.frozen:
                await asyncio.Event().wait()
            writer.write(data)
            await writer.drain()

    task = asyncio.create_task(send())
    try:
        while data := await reader.read(65536):
            if count:
                total += len(data)
                with open(counter, "w") as f:
                    f.write(str(total))
            await queue.put((loop.time() + delay, data))
        await queue.put(None)
        await task
    except (ConnectionError, OSError):
        pass
    finally:
        task.cancel()
        writer.close()


async def handle(r, w):
    link = Link()
    try:
        ur, uw = await asyncio.open_connection("127.0.0.1", dest)
    except OSError:
        w.close()
        return
    link.writers = [w, uw]
    links.add(link)
    await asyncio.gather(pump(link, r, uw, False), pump(link, ur, w, True), return_exceptions=True)
    links.discard(link)


def cut():
    for link in list(links):
        for w in link.writers:
            w.transport.abort()


def freeze():
    for link in links:
        link.frozen = True


async def main():
    loop = asyncio.get_running_loop()
    loop.add_signal_handler(signal.SIGUSR1, cut)
    loop.add_signal_handler(signal.SIGUSR2, freeze)
    server = await asyncio.start_server(handle, "127.0.0.1", listen)
    async with server:
        await server.serve_forever()


asyncio.run(main())
