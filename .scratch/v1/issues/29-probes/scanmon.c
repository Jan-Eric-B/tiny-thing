/* Ticket 29 monitor: for <seconds>, poll the canvas LUT entry OSD1 scans
 * (read-enable only, as osdregs -c) every 2 ms. Print each change of the
 * scanned address and, at every change and every second, the share of
 * non-black pixels per third of the native rows of the buffer it scans
 * (uncached /dev/mem read, what the display engine reads).
 *
 * usage: scanmon <seconds>
 */
#define _GNU_SOURCE
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

#define W 480
#define H 800
#define SIZE (W * H * 4)

static volatile uint32_t *vpu, *dmc;
static int memfd;

static double now(void)
{
	struct timespec ts;
	clock_gettime(CLOCK_MONOTONIC, &ts);
	return ts.tv_sec + ts.tv_nsec / 1e9;
}

static uint32_t scanned(uint32_t *stride, uint32_t *height, uint32_t *ctrl)
{
	uint32_t w0 = vpu[0x1a1b];
	*ctrl = vpu[0x1a10];
	dmc[0x50 / 4] = (1u << 8) | ((w0 >> 16) & 0xff);
	uint32_t lo = dmc[0x54 / 4], hi = dmc[0x58 / 4];
	*stride = (((lo >> 29) & 7) | ((hi & 0x1ff) << 3)) << 3;
	*height = (hi >> 9) & 0x1fff;
	return (lo & 0x1fffffff) << 3;
}

static void stats(uint32_t addr, int out[3])
{
	const volatile uint32_t *p = mmap(NULL, SIZE, PROT_READ, MAP_SHARED, memfd, addr);
	out[0] = out[1] = out[2] = -1;
	if (p == MAP_FAILED)
		return;
	long n[3] = {0};
	for (int y = 0; y < H; y++)
		for (int x = 0; x < W; x++)
			if (p[y * W + x] & 0x00ffffff)
				n[y * 3 / H]++;
	munmap((void *)p, SIZE);
	for (int i = 0; i < 3; i++)
		out[i] = n[i] * 100 / (W * H / 3);
}

int main(int argc, char **argv)
{
	double dur = argc > 1 ? atof(argv[1]) : 10;
	memfd = open("/dev/mem", O_RDWR | O_SYNC);
	if (memfd < 0) { perror("open"); return 1; }
	vpu = mmap(NULL, 0x40000, PROT_READ, MAP_SHARED, memfd, 0xff900000UL);
	dmc = mmap(NULL, 0x1000, PROT_READ | PROT_WRITE, MAP_SHARED, memfd, 0xff638000UL);
	if (vpu == MAP_FAILED || dmc == MAP_FAILED) { perror("mmap"); return 1; }
	double t0 = now(), next = 0;
	uint32_t last = 0xffffffff;
	setvbuf(stdout, NULL, _IOLBF, 0);
	for (;;) {
		double t = now() - t0;
		if (t > dur)
			break;
		uint32_t stride, height, ctrl;
		uint32_t a = scanned(&stride, &height, &ctrl);
		if (a != last || t >= next) {
			int s[3];
			stats(a, s);
			printf("%7.3f %s addr=0x%08x stride=%u h=%u ctrl=%08x nonblack%%=%d/%d/%d\n",
			       t, a != last ? "CHANGE" : "tick  ", a, stride, height,
			       ctrl, s[0], s[1], s[2]);
			last = a;
			if (t >= next)
				next = (int)t + 1;
		}
		usleep(2000);
	}
	return 0;
}
