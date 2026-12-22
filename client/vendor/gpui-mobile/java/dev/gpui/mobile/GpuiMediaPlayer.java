// Added by Proscenium: see the README of the vendored gpui-mobile.
package dev.gpui.mobile;

import android.app.Activity;
import android.graphics.Bitmap;
import android.graphics.ImageFormat;
import android.graphics.Rect;
import android.media.AudioAttributes;
import android.media.AudioFocusRequest;
import android.media.AudioManager;
import android.media.Image;
import android.media.ImageReader;
import android.media.MediaExtractor;
import android.media.MediaFormat;
import android.media.MediaMetadataRetriever;
import android.media.MediaPlayer;
import android.os.Build;
import android.os.Handler;
import android.os.HandlerThread;
import android.util.Log;
import java.nio.ByteBuffer;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.Set;
import java.util.concurrent.CountDownLatch;

/**
 * A media file played for the native side ({@code media_player.rs}).
 *
 * <p>MediaPlayer is not thread-safe and calls back on the Looper of the thread that
 * created it, so each player lives on a thread of its own. The native side posts
 * commands to it and reads the state kept here, without waiting for the player. A
 * video's frames go to an ImageReader and from there, as YUV_420_888 planes, to
 * {@code nativeOnFrame} on a second thread. MediaPlayer plays the sound itself, after
 * asking for audio focus. Open players are paused while the activity is paused.
 */
public final class GpuiMediaPlayer {

    private static final String TAG = "GpuiMediaPlayer";
    /** How often the position is read while playing. */
    private static final long TICK_MS = 100;

    private static final Set<GpuiMediaPlayer> OPEN = new HashSet<>();

    private final long id;
    private final boolean video;
    private final AudioManager audio;
    private final AudioAttributes attributes;
    private final HandlerThread thread;
    private final Handler handler;
    private final HandlerThread frameThread;
    private final Handler frameHandler;

    // Used on the player's thread only.
    private MediaPlayer player;
    private AudioFocusRequest focus;
    private boolean released;

    /** Written on the player's thread, read on the frame thread. */
    private volatile ImageReader reader;

    // The state the native side reads. A command sets what it changes at once, so that
    // the change shows before the player's thread carries it out.
    private volatile boolean playing;
    private volatile boolean completed;
    private volatile int position;
    private volatile int duration = -1;
    private volatile String error;

    // Known once prepared.
    private volatile int width;
    private volatile int height;
    private volatile int rotation;
    private volatile int colorStandard;
    private volatile int colorRange;

    private final Runnable tick = this::tick;

    private GpuiMediaPlayer(Activity activity, long id, boolean video) {
        this.id = id;
        this.video = video;
        audio = activity.getSystemService(AudioManager.class);
        attributes = new AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_MEDIA)
                .setContentType(video
                        ? AudioAttributes.CONTENT_TYPE_MOVIE
                        : AudioAttributes.CONTENT_TYPE_MUSIC)
                .build();
        thread = new HandlerThread(TAG);
        thread.start();
        handler = new Handler(thread.getLooper());
        frameThread = new HandlerThread(TAG + "Frames");
        frameThread.start();
        frameHandler = new Handler(frameThread.getLooper());
    }

    /**
     * Opens the file at {@code path} and prepares it, blocking until it can play. A
     * video's frames go to {@code nativeOnFrame} under {@code id}. Called by a native
     * worker thread, never the UI or GPUI event thread.
     */
    public static GpuiMediaPlayer open(Activity activity, long id, String path, boolean video)
            throws Exception {
        GpuiMediaPlayer media = new GpuiMediaPlayer(activity, id, video);
        CountDownLatch prepared = new CountDownLatch(1);
        Exception[] failure = new Exception[1];
        media.handler.post(() -> {
            try {
                media.prepare(path);
            } catch (Exception e) {
                failure[0] = e;
            }
            prepared.countDown();
        });
        prepared.await();
        if (failure[0] != null) {
            media.release();
            throw failure[0];
        }
        synchronized (OPEN) {
            OPEN.add(media);
        }
        return media;
    }

    /**
     * Whether the video the retriever reads, turned as it is to be shown, is wider than
     * {@code maxWidth} or taller than {@code maxHeight}; false when its size is unknown.
     */
    private static boolean largerThan(
            MediaMetadataRetriever retriever, int maxWidth, int maxHeight) {
        try {
            int width =
                    Integer.parseInt(
                            retriever.extractMetadata(
                                    MediaMetadataRetriever.METADATA_KEY_VIDEO_WIDTH));
            int height =
                    Integer.parseInt(
                            retriever.extractMetadata(
                                    MediaMetadataRetriever.METADATA_KEY_VIDEO_HEIGHT));
            String rotation =
                    retriever.extractMetadata(MediaMetadataRetriever.METADATA_KEY_VIDEO_ROTATION);
            if ("90".equals(rotation) || "270".equals(rotation)) {
                int turned = width;
                width = height;
                height = turned;
            }
            return width > maxWidth || height > maxHeight;
        } catch (NumberFormatException e) {
            return false;
        }
    }

    /**
     * A frame of the video at {@code path}, for its poster: the sync frame nearest
     * {@code atUs} microseconds in, or halfway through a shorter video, turned as the
     * video is to be shown and fitted to {@code maxWidth} by {@code maxHeight}. Returns its
     * width, its height, then its pixels as ARGB, row by row. It blocks while the frame is
     * decoded.
     */
    public static int[] posterFrame(String path, long atUs, int maxWidth, int maxHeight)
            throws Exception {
        MediaMetadataRetriever retriever = new MediaMetadataRetriever();
        try {
            retriever.setDataSource(path);
            String duration =
                    retriever.extractMetadata(MediaMetadataRetriever.METADATA_KEY_DURATION);
            if (duration != null) {
                atUs = Math.min(atUs, Long.parseLong(duration) * 1000 / 2);
            }
            // A frame larger than the box is decoded at the box's size where Android can
            // (8.1 and later): a 4K frame at full size alone takes 33 MB.
            Bitmap frame =
                    Build.VERSION.SDK_INT >= Build.VERSION_CODES.O_MR1
                                    && largerThan(retriever, maxWidth, maxHeight)
                            ? retriever.getScaledFrameAtTime(
                                    atUs,
                                    MediaMetadataRetriever.OPTION_CLOSEST_SYNC,
                                    maxWidth,
                                    maxHeight)
                            : retriever.getFrameAtTime(
                                    atUs, MediaMetadataRetriever.OPTION_CLOSEST_SYNC);
            if (frame == null) {
                throw new IllegalStateException("the video has no frame to show");
            }
            float scale =
                    Math.min(
                            1f,
                            Math.min(
                                    maxWidth / (float) frame.getWidth(),
                                    maxHeight / (float) frame.getHeight()));
            if (scale < 1f) {
                Bitmap scaled =
                        Bitmap.createScaledBitmap(
                                frame,
                                Math.max(1, Math.round(frame.getWidth() * scale)),
                                Math.max(1, Math.round(frame.getHeight() * scale)),
                                true);
                frame.recycle();
                frame = scaled;
            }
            int width = frame.getWidth();
            int height = frame.getHeight();
            int[] picture = new int[2 + width * height];
            picture[0] = width;
            picture[1] = height;
            frame.getPixels(picture, 2, width, 0, 0, width, height);
            frame.recycle();
            return picture;
        } finally {
            try {
                retriever.release();
            } catch (Exception ignored) {
            }
        }
    }

    /** Pauses every open player; the activity calls it from {@code onPause}. */
    static void pauseAll() {
        ArrayList<GpuiMediaPlayer> open;
        synchronized (OPEN) {
            open = new ArrayList<>(OPEN);
        }
        for (GpuiMediaPlayer media : open) {
            media.pause();
        }
    }

    private void prepare(String path) throws Exception {
        readMetadata(path);
        player = new MediaPlayer();
        player.setAudioAttributes(attributes);
        player.setOnCompletionListener(mp -> {
            completed = true;
            playing = false;
            position = duration >= 0 ? duration : mp.getCurrentPosition();
            abandonFocus();
        });
        player.setOnErrorListener((mp, what, extra) -> {
            error = describe(what, extra);
            playing = false;
            Log.w(TAG, "playing failed: " + error);
            abandonFocus();
            return true;
        });
        player.setDataSource(path);
        player.prepare();
        duration = player.getDuration();
        if (video && (width <= 0 || height <= 0)) {
            // MediaPlayer gives the size the video is shown at, turned by its rotation.
            boolean sideways = rotation % 180 == 90;
            width = sideways ? player.getVideoHeight() : player.getVideoWidth();
            height = sideways ? player.getVideoWidth() : player.getVideoHeight();
        }
        if (video && width > 0 && height > 0) {
            ImageReader reader = ImageReader.newInstance(width, height, ImageFormat.YUV_420_888, 3);
            reader.setOnImageAvailableListener(this::onImageAvailable, frameHandler);
            player.setSurface(reader.getSurface());
            this.reader = reader;
        } else {
            width = 0;
            height = 0;
        }
    }

    /**
     * The size of a video's frames, the rotation it is to be shown with and its colour
     * description, which frames written to an ImageReader do not carry. Unknown values
     * stay 0.
     */
    private void readMetadata(String path) {
        if (!video) {
            return;
        }
        MediaMetadataRetriever retriever = new MediaMetadataRetriever();
        try {
            retriever.setDataSource(path);
            String degrees =
                    retriever.extractMetadata(MediaMetadataRetriever.METADATA_KEY_VIDEO_ROTATION);
            if (degrees != null) {
                rotation = Integer.parseInt(degrees);
            }
        } catch (Exception e) {
            Log.w(TAG, "reading the video's rotation failed", e);
        } finally {
            try {
                retriever.release();
            } catch (Exception ignored) {
            }
        }
        MediaExtractor extractor = new MediaExtractor();
        try {
            extractor.setDataSource(path);
            for (int i = 0; i < extractor.getTrackCount(); i++) {
                MediaFormat format = extractor.getTrackFormat(i);
                String mime = format.getString(MediaFormat.KEY_MIME);
                if (mime == null || !mime.startsWith("video/")) {
                    continue;
                }
                if (format.containsKey(MediaFormat.KEY_WIDTH)
                        && format.containsKey(MediaFormat.KEY_HEIGHT)) {
                    width = format.getInteger(MediaFormat.KEY_WIDTH);
                    height = format.getInteger(MediaFormat.KEY_HEIGHT);
                }
                if (format.containsKey(MediaFormat.KEY_COLOR_STANDARD)) {
                    colorStandard = format.getInteger(MediaFormat.KEY_COLOR_STANDARD);
                }
                if (format.containsKey(MediaFormat.KEY_COLOR_RANGE)) {
                    colorRange = format.getInteger(MediaFormat.KEY_COLOR_RANGE);
                }
                break;
            }
        } catch (Exception e) {
            Log.w(TAG, "reading the video's size and colours failed", e);
        } finally {
            extractor.release();
        }
    }

    /** Plays, from the start if it had ended. */
    public void play() {
        playing = true;
        handler.post(() -> {
            if (released || error != null) {
                return;
            }
            if (audio.requestAudioFocus(focus()) != AudioManager.AUDIOFOCUS_REQUEST_GRANTED) {
                Log.w(TAG, "audio focus refused");
                playing = false;
                return;
            }
            if (completed) {
                completed = false;
                position = 0;
            }
            player.start();
            handler.removeCallbacks(tick);
            handler.postDelayed(tick, TICK_MS);
        });
    }

    /**
     * Pauses, and gives up the audio focus, so that an app this one interrupted (a music
     * player) is told it may play again. {@link #play} asks for the focus again.
     */
    public void pause() {
        playing = false;
        handler.post(() -> {
            if (released || error != null) {
                return;
            }
            if (player.isPlaying()) {
                player.pause();
            }
            position = player.getCurrentPosition();
            abandonFocus();
        });
    }

    /**
     * Moves to {@code ms}, to the closest frame rather than a key frame. A player that
     * had ended stays paused there, and plays from there when told to.
     */
    public void seekTo(int ms) {
        position = ms;
        completed = false;
        handler.post(() -> {
            if (released || error != null) {
                return;
            }
            player.seekTo(ms, MediaPlayer.SEEK_CLOSEST);
        });
    }

    /** Sets the volume, from 0 (silent) to 1 (unchanged). */
    public void setVolume(float volume) {
        handler.post(() -> {
            if (released || error != null) {
                return;
            }
            player.setVolume(volume, volume);
        });
    }

    /** Stops and frees the player. Nothing may be called after. */
    public void release() {
        synchronized (OPEN) {
            OPEN.remove(this);
        }
        playing = false;
        handler.post(() -> {
            released = true;
            handler.removeCallbacks(tick);
            abandonFocus();
            if (player != null) {
                player.release();
            }
            ImageReader reader = this.reader;
            frameHandler.post(() -> {
                if (reader != null) {
                    reader.close();
                }
                frameThread.quitSafely();
            });
            thread.quitSafely();
        });
    }

    public boolean isPlaying() {
        return playing;
    }

    public boolean isCompleted() {
        return completed;
    }

    /** The position in milliseconds. */
    public int position() {
        return position;
    }

    /** The length in milliseconds, or -1 when it is not known. */
    public int duration() {
        return duration;
    }

    /** What went wrong while playing, or null. */
    public String error() {
        return error;
    }

    /** The size of the video's frames, before the rotation; 0 without a picture. */
    public int width() {
        return width;
    }

    public int height() {
        return height;
    }

    /** The clockwise rotation, in degrees, the video is to be shown with. */
    public int rotation() {
        return rotation;
    }

    /** A {@code MediaFormat.COLOR_STANDARD_} value, or 0 when the file gives none. */
    public int colorStandard() {
        return colorStandard;
    }

    /** A {@code MediaFormat.COLOR_RANGE_} value, or 0 when the file gives none. */
    public int colorRange() {
        return colorRange;
    }

    private void tick() {
        if (released || error != null) {
            return;
        }
        position = player.getCurrentPosition();
        if (player.isPlaying()) {
            handler.postDelayed(tick, TICK_MS);
        }
    }

    private AudioFocusRequest focus() {
        if (focus == null) {
            focus = new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                    .setAudioAttributes(attributes)
                    .setOnAudioFocusChangeListener(this::focusChanged, handler)
                    .build();
        }
        return focus;
    }

    /**
     * Another app took the sound: pause, as the Android guide on audio focus asks. A
     * loss that allows ducking is left to the system, which lowers the volume.
     */
    private void focusChanged(int change) {
        if (change == AudioManager.AUDIOFOCUS_LOSS
                || change == AudioManager.AUDIOFOCUS_LOSS_TRANSIENT) {
            pause();
        }
    }

    private void abandonFocus() {
        if (focus != null) {
            audio.abandonAudioFocusRequest(focus);
        }
    }

    private void onImageAvailable(ImageReader from) {
        Image image;
        try {
            image = from.acquireLatestImage();
        } catch (IllegalStateException e) {
            return;
        }
        if (image == null) {
            return;
        }
        try {
            Rect crop = image.getCropRect();
            Image.Plane[] planes = image.getPlanes();
            nativeOnFrame(id, crop.left, crop.top, crop.width(), crop.height(),
                    planes[0].getBuffer(), planes[0].getRowStride(), planes[0].getPixelStride(),
                    planes[1].getBuffer(), planes[2].getBuffer(),
                    planes[1].getRowStride(), planes[1].getPixelStride());
        } catch (Exception e) {
            Log.w(TAG, "reading a frame failed", e);
        } finally {
            image.close();
        }
    }

    private static String describe(int what, int extra) {
        String reason;
        switch (extra) {
            case MediaPlayer.MEDIA_ERROR_IO:
                reason = "the file could not be read";
                break;
            case MediaPlayer.MEDIA_ERROR_MALFORMED:
                reason = "the file is malformed";
                break;
            case MediaPlayer.MEDIA_ERROR_UNSUPPORTED:
                reason = "the format is not supported";
                break;
            case MediaPlayer.MEDIA_ERROR_TIMED_OUT:
                reason = "the player timed out";
                break;
            default:
                reason = what == MediaPlayer.MEDIA_ERROR_SERVER_DIED
                        ? "the media server stopped"
                        : "error " + what + " (" + extra + ")";
        }
        return reason;
    }

    private static native void nativeOnFrame(long id, int left, int top, int width, int height,
            ByteBuffer y, int yRowStride, int yPixelStride,
            ByteBuffer u, ByteBuffer v, int uvRowStride, int uvPixelStride);
}
