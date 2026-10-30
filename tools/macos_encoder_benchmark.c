// Build with the production macos_videotoolbox.c and Apple video frameworks.
// Synthetic encoder throughput only: no capture, display, network or power claim.
#include <CoreVideo/CoreVideo.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
#include <fcntl.h>
#include <unistd.h>

extern void *ascry_vt_h264_open(int32_t, int32_t, int32_t, int32_t, int32_t *);
extern int ascry_vt_h264_encode(void *, void *, uint8_t **, size_t *, int32_t *);
extern void ascry_vt_h264_free(uint8_t *);
extern void ascry_vt_h264_close(void *);
static double seconds(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec + t.tv_nsec / 1e9; }
static int compare(const void *a, const void *b) { double x=*(const double *)a, y=*(const double *)b; return (x>y)-(x<y); }
int main(int argc, char **argv) {
    char *end = NULL;
    long count = argc == 3 ? strtol(argv[1], &end, 10) : 0;
    if (count < 1 || count > 10000 || !end || *end) {
        fprintf(stderr,"usage: encoder-benchmark FRAMES NEW_OUTPUT_H264 (1..10000)\n"); return 2;
    }
    int fd = open(argv[2], O_WRONLY|O_CREAT|O_EXCL, 0600);
    if (fd < 0) { perror("output"); return 2; }
    FILE *output = fdopen(fd,"wb");
    if (!output) { close(fd); return 2; }
    CVPixelBufferRef pixel = NULL;
    int32_t status = 0;
    void *encoder = ascry_vt_h264_open(1920,1080,60,20000000,&status);
    if (!encoder) { fprintf(stderr,"encoder open status=%d\n",status); fclose(output); return 1; }
    CVReturn result = CVPixelBufferCreate(NULL,1920,1080,kCVPixelFormatType_32BGRA,NULL,&pixel);
    double *times = calloc((size_t)count,sizeof(double));
    int failed = result != kCVReturnSuccess || !pixel || !times;
    size_t total = 0;
    for (long frame=0; frame<count && !failed; frame++) {
        if (CVPixelBufferLockBaseAddress(pixel,0) != kCVReturnSuccess) { failed=1; break; }
        uint8_t *base = CVPixelBufferGetBaseAddress(pixel);
        size_t stride = CVPixelBufferGetBytesPerRow(pixel);
        if (!base || stride < 1920*4) { CVPixelBufferUnlockBaseAddress(pixel,0); failed=1; break; }
        for (int y=0; y<1080; y++) for (int x=0; x<1920; x++) {
            uint8_t *p = base + (size_t)y*stride + (size_t)x*4;
            int bar = ((x+(int)frame*8)/100)%2;
            p[0]=bar?200:24; p[1]=bar?200:24; p[2]=bar?0:24; p[3]=255;
        }
        CVPixelBufferUnlockBaseAddress(pixel,0);
        uint8_t *bytes = NULL; size_t length = 0;
        double started = seconds();
        int ok = ascry_vt_h264_encode(encoder,pixel,&bytes,&length,&status);
        times[frame]=(seconds()-started)*1000;
        if (!ok || !bytes || !length) { fprintf(stderr,"encode frame=%ld status=%d\n",frame,status); failed=1; }
        else if (fwrite(bytes,1,length,output)!=length) failed=1;
        total+=length; ascry_vt_h264_free(bytes);
    }
    if (!failed) {
        qsort(times,(size_t)count,sizeof(double),compare);
        printf("{\"frames\":%ld,\"bytes\":%zu,\"encode_p50_ms\":%.3f,\"encode_p95_ms\":%.3f}\n",
            count,total,times[(count-1)/2],times[(count-1)*95/100]);
    }
    free(times); if (pixel) CVPixelBufferRelease(pixel); ascry_vt_h264_close(encoder);
    if (fclose(output)) failed=1;
    return failed;
}
