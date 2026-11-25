/* roienc: encodes raw NV12 frames read from stdin with one libavcodec encoder,
 * giving each frame its own regions of interest (QP offsets) and keyframe request.
 * The GStreamer encoders Prostir uses (vah264enc, vah265enc, nvh26xenc, x264enc in
 * 1.28) take no regions of interest; libavcodec's VA-API and x264 encoders do, so
 * the ROI part of the bench goes through this.
 *
 * Usage: roienc ENCODER WIDTH HEIGHT CONTROL OUT STATS [option=value ...]
 *   ENCODER  hevc_vaapi, h264_vaapi, libx264, hevc_nvenc, h264_nvenc
 *   CONTROL  one line per frame: "pts key n [x y w h delta]*n"; pts in 1/60 s,
 *            key 0 or 1, delta a QP offset (negative: better), at most 32 regions
 *   OUT      the encoded elementary stream (Annex B)
 *   STATS    one JSON line per encoded frame
 *   options  passed to the encoder as they are (b=33M, rc_mode=CBR, ...)
 * The VA device is $ROIENC_DEVICE or libva's default.
 *
 * Build: cc -O2 -o roienc roienc.c $(pkg-config --cflags --libs libavcodec libavutil)
 */
#include <libavcodec/avcodec.h>
#include <libavutil/frame.h>
#include <libavutil/hwcontext.h>
#include <libavutil/opt.h>
#include <libavutil/time.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define MAX_ROI 32
#define MAX_FRAMES 100000

struct sent {
    int64_t pts;
    int64_t t_in;   /* before the upload */
    int64_t t_up;   /* after the upload, before the encoder */
};

static struct sent sent[MAX_FRAMES];
static int n_sent, n_out;

static void die(const char *what, int err)
{
    char buf[256] = "";
    if (err)
        av_strerror(err, buf, sizeof buf);
    fprintf(stderr, "roienc: %s %s\n", what, buf);
    exit(1);
}

static int read_full(void *buf, size_t size)
{
    size_t got = 0;
    while (got < size) {
        size_t n = fread((char *)buf + got, 1, size - got, stdin);
        if (n == 0)
            return got == 0 ? 0 : -1;
        got += n;
    }
    return 1;
}

/* Takes every packet the encoder has ready. */
static void drain(AVCodecContext *ctx, AVPacket *pkt, FILE *out, FILE *stats)
{
    for (;;) {
        int err = avcodec_receive_packet(ctx, pkt);
        if (err == AVERROR(EAGAIN) || err == AVERROR_EOF)
            return;
        if (err < 0)
            die("receive_packet", err);
        int64_t now = av_gettime_relative();
        fwrite(pkt->data, 1, pkt->size, out);
        /* No frames from the future: packets come in the order frames went in. */
        int i = n_out;
        while (i < n_sent && sent[i].pts != pkt->pts)
            i++;
        if (i < n_sent) {
            fprintf(stats,
                    "{\"n\": %d, \"pts\": %lld, \"bytes\": %d, \"key\": %s, "
                    "\"upload_ms\": %.3f, \"enc_ms\": %.3f, \"waited\": %d}\n",
                    i, (long long)pkt->pts, pkt->size,
                    (pkt->flags & AV_PKT_FLAG_KEY) ? "true" : "false",
                    (sent[i].t_up - sent[i].t_in) / 1000.0,
                    (now - sent[i].t_up) / 1000.0,
                    /* frames sent after it before it came out */
                    n_sent - 1 - i);
            n_out = i + 1;
        } else {
            fprintf(stats, "{\"n\": -1, \"pts\": %lld, \"bytes\": %d, \"key\": %s}\n",
                    (long long)pkt->pts, pkt->size,
                    (pkt->flags & AV_PKT_FLAG_KEY) ? "true" : "false");
        }
        av_packet_unref(pkt);
    }
}

int main(int argc, char **argv)
{
    if (argc < 7) {
        fprintf(stderr, "usage: roienc ENCODER WIDTH HEIGHT CONTROL OUT STATS [opt=value ...]\n");
        return 2;
    }
    const char *name = argv[1];
    int width = atoi(argv[2]), height = atoi(argv[3]);
    FILE *control = fopen(argv[4], "r");
    FILE *out = fopen(argv[5], "wb");
    FILE *stats = fopen(argv[6], "w");
    if (!control || !out || !stats)
        die("cannot open the control, output or stats file", 0);
    setvbuf(stats, NULL, _IOLBF, 0);

    const AVCodec *codec = avcodec_find_encoder_by_name(name);
    if (!codec)
        die("no such encoder", 0);
    AVCodecContext *ctx = avcodec_alloc_context3(codec);
    ctx->width = width;
    ctx->height = height;
    ctx->time_base = (AVRational){1, 60};
    ctx->framerate = (AVRational){60, 1};
    ctx->max_b_frames = 0;
    ctx->color_range = AVCOL_RANGE_MPEG;
    ctx->colorspace = AVCOL_SPC_BT709;
    ctx->color_primaries = AVCOL_PRI_BT709;
    ctx->color_trc = AVCOL_TRC_BT709;

    int va = strstr(name, "_vaapi") != NULL;
    AVBufferRef *device = NULL, *frames = NULL;
    if (va) {
        int err = av_hwdevice_ctx_create(&device, AV_HWDEVICE_TYPE_VAAPI,
                                         getenv("ROIENC_DEVICE"), NULL, 0);
        if (err < 0)
            die("no VA-API device", err);
        frames = av_hwframe_ctx_alloc(device);
        AVHWFramesContext *fc = (AVHWFramesContext *)frames->data;
        fc->format = AV_PIX_FMT_VAAPI;
        fc->sw_format = AV_PIX_FMT_NV12;
        fc->width = width;
        fc->height = height;
        fc->initial_pool_size = 16;
        if ((err = av_hwframe_ctx_init(frames)) < 0)
            die("VA-API frames", err);
        ctx->pix_fmt = AV_PIX_FMT_VAAPI;
        ctx->hw_frames_ctx = av_buffer_ref(frames);
    } else {
        ctx->pix_fmt = AV_PIX_FMT_NV12;
    }

    AVDictionary *opts = NULL;
    for (int i = 7; i < argc; i++) {
        char *eq = strchr(argv[i], '=');
        if (!eq)
            die("an option is not key=value:", 0);
        *eq = 0;
        av_dict_set(&opts, argv[i], eq + 1, 0);
    }
    int err = avcodec_open2(ctx, codec, &opts);
    if (err < 0)
        die("cannot open the encoder", err);
    const AVDictionaryEntry *left = NULL;
    while ((left = av_dict_iterate(opts, left)))
        fprintf(stderr, "roienc: option not taken: %s=%s\n", left->key, left->value);
    av_dict_free(&opts);

    AVFrame *sw = av_frame_alloc();
    sw->format = AV_PIX_FMT_NV12;
    sw->width = width;
    sw->height = height;
    if ((err = av_frame_get_buffer(sw, 0)) < 0)
        die("frame buffer", err);
    size_t ysize = (size_t)width * height, uvsize = ysize / 2;
    unsigned char *raw = malloc(ysize + uvsize);
    AVPacket *pkt = av_packet_alloc();
    char line[8192];

    while (fgets(line, sizeof line, control)) {
        char *p = line, *e;
        long long pts = strtoll(p, &e, 10);
        if (e == p)
            continue;
        p = e;
        int key = (int)strtol(p, &p, 10);
        int n = (int)strtol(p, &p, 10);
        if (n > MAX_ROI)
            n = MAX_ROI;
        int r = read_full(raw, ysize + uvsize);
        if (r == 0)
            break;
        if (r < 0)
            die("a frame was cut short", 0);
        if (n_sent >= MAX_FRAMES)
            die("too many frames", 0);

        av_frame_make_writable(sw);
        for (int y = 0; y < height; y++)
            memcpy(sw->data[0] + (size_t)y * sw->linesize[0], raw + (size_t)y * width, width);
        for (int y = 0; y < height / 2; y++)
            memcpy(sw->data[1] + (size_t)y * sw->linesize[1], raw + ysize + (size_t)y * width, width);

        int64_t t_in = av_gettime_relative();
        AVFrame *frame;
        if (va) {
            frame = av_frame_alloc();
            if ((err = av_hwframe_get_buffer(frames, frame, 0)) < 0)
                die("VA surface", err);
            if ((err = av_hwframe_transfer_data(frame, sw, 0)) < 0)
                die("upload", err);
        } else {
            frame = av_frame_clone(sw);
        }
        int64_t t_up = av_gettime_relative();
        frame->pts = pts;
        frame->pict_type = key ? AV_PICTURE_TYPE_I : AV_PICTURE_TYPE_NONE;
        if (n > 0) {
            AVFrameSideData *sd = av_frame_new_side_data(
                frame, AV_FRAME_DATA_REGIONS_OF_INTEREST, sizeof(AVRegionOfInterest) * n);
            AVRegionOfInterest *roi = (AVRegionOfInterest *)sd->data;
            for (int i = 0; i < n; i++) {
                int x = (int)strtol(p, &p, 10), y = (int)strtol(p, &p, 10);
                int w = (int)strtol(p, &p, 10), h = (int)strtol(p, &p, 10);
                int d = (int)strtol(p, &p, 10);
                /* The encoders scale qoffset by their QP range (51 for 8-bit
                 * H.264 and HEVC), so d/51 is a QP offset of d. */
                roi[i] = (AVRegionOfInterest){
                    .self_size = sizeof(AVRegionOfInterest),
                    .top = y, .bottom = y + h, .left = x, .right = x + w,
                    .qoffset = (AVRational){d, 51},
                };
            }
        }
        sent[n_sent++] = (struct sent){pts, t_in, t_up};
        if ((err = avcodec_send_frame(ctx, frame)) < 0)
            die("send_frame", err);
        av_frame_free(&frame);
        drain(ctx, pkt, out, stats);
    }
    avcodec_send_frame(ctx, NULL);
    drain(ctx, pkt, out, stats);
    fclose(out);
    fclose(stats);
    avcodec_free_context(&ctx);
    av_buffer_unref(&frames);
    av_buffer_unref(&device);
    return 0;
}
