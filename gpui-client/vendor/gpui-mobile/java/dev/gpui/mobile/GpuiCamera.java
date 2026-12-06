// Added by Proscenium: see the README of the vendored gpui-mobile.
package dev.gpui.mobile;

import android.app.Activity;
import android.graphics.ImageFormat;
import android.hardware.camera2.CameraAccessException;
import android.hardware.camera2.CameraCaptureSession;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraDevice;
import android.hardware.camera2.CameraManager;
import android.hardware.camera2.CaptureRequest;
import android.hardware.camera2.params.OutputConfiguration;
import android.hardware.camera2.params.SessionConfiguration;
import android.hardware.camera2.params.StreamConfigurationMap;
import android.media.Image;
import android.media.ImageReader;
import android.os.Build;
import android.os.Handler;
import android.os.HandlerThread;
import android.util.Log;
import android.util.Size;
import android.view.Display;
import android.view.Surface;
import java.nio.ByteBuffer;
import java.util.Collections;

/**
 * The camera's frames for the native side ({@code camera.rs}): the back camera, or else
 * the first one, sends its YUV_420_888 frames to {@code nativeOnFrame} through Camera2.
 * One camera runs at a time. It is closed while the activity is paused and opened again
 * when it resumes.
 */
public final class GpuiCamera {

    private static final String TAG = "GpuiCamera";
    /** The frame size used is the one whose pixel count is closest to this. */
    private static final int TARGET_PIXELS = 1280 * 720;

    private static Activity activity;
    /** The native side asked for frames and has not stopped them. */
    private static boolean wanted;
    private static boolean resumed;
    /** Counts the cameras opened, so that callbacks of a closed one are ignored. */
    private static long generation;

    private static HandlerThread thread;
    private static Handler handler;
    private static ImageReader reader;
    private static CameraDevice device;
    private static CameraCaptureSession session;
    private static int sensorOrientation;
    private static boolean front;

    private GpuiCamera() {}

    /** Start sending frames. Returns why it cannot, or null. */
    public static synchronized String start(Activity activity) {
        close();
        GpuiCamera.activity = activity;
        wanted = true;
        if (!resumed) {
            return null;
        }
        String error = open();
        if (error != null) {
            wanted = false;
        }
        return error;
    }

    /** Stop sending frames and close the camera. */
    public static synchronized void stop() {
        wanted = false;
        close();
        activity = null;
    }

    /** The activity was paused: the camera is closed so that other apps can use it. */
    static synchronized void onPause() {
        resumed = false;
        close();
    }

    /** The activity resumed: the camera opens again if frames are wanted. */
    static synchronized void onResume() {
        resumed = true;
        if (wanted && device == null) {
            String error = open();
            if (error != null) {
                fail(error);
            }
        }
    }

    /** Open the camera; frames follow once its session is configured. */
    private static String open() {
        CameraManager manager = activity.getSystemService(CameraManager.class);
        if (manager == null) {
            return "No camera service";
        }
        try {
            String id = pickCamera(manager);
            if (id == null) {
                return "This device has no camera";
            }
            CameraCharacteristics characteristics = manager.getCameraCharacteristics(id);
            Integer orientation = characteristics.get(CameraCharacteristics.SENSOR_ORIENTATION);
            sensorOrientation = orientation == null ? 0 : orientation;
            Integer facing = characteristics.get(CameraCharacteristics.LENS_FACING);
            front = facing != null && facing == CameraCharacteristics.LENS_FACING_FRONT;
            StreamConfigurationMap map =
                    characteristics.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP);
            Size size = map == null ? null : pickSize(map.getOutputSizes(ImageFormat.YUV_420_888));
            if (size == null) {
                return "The camera has no YUV output";
            }
            int[] focusModes = characteristics.get(CameraCharacteristics.CONTROL_AF_AVAILABLE_MODES);

            thread = new HandlerThread(TAG);
            thread.start();
            handler = new Handler(thread.getLooper());
            reader = ImageReader.newInstance(
                    size.getWidth(), size.getHeight(), ImageFormat.YUV_420_888, 2);
            reader.setOnImageAvailableListener(GpuiCamera::onImageAvailable, handler);
            long opened = ++generation;
            manager.openCamera(id, new CameraDevice.StateCallback() {
                @Override
                public void onOpened(CameraDevice camera) {
                    synchronized (GpuiCamera.class) {
                        if (opened != generation) {
                            camera.close();
                            return;
                        }
                        device = camera;
                        createSession(opened, focusModes);
                    }
                }

                @Override
                public void onDisconnected(CameraDevice camera) {
                    camera.close();
                    synchronized (GpuiCamera.class) {
                        if (opened == generation) {
                            device = null;
                            fail("The camera was disconnected");
                        }
                    }
                }

                @Override
                public void onError(CameraDevice camera, int error) {
                    camera.close();
                    synchronized (GpuiCamera.class) {
                        if (opened == generation) {
                            device = null;
                            fail("The camera failed (error " + error + ")");
                        }
                    }
                }
            }, handler);
            return null;
        } catch (CameraAccessException | SecurityException | IllegalArgumentException e) {
            close();
            return "Opening the camera failed: " + e.getMessage();
        }
    }

    /** The first back camera, or else the first camera. */
    private static String pickCamera(CameraManager manager) throws CameraAccessException {
        String[] ids = manager.getCameraIdList();
        for (String id : ids) {
            Integer facing = manager.getCameraCharacteristics(id)
                    .get(CameraCharacteristics.LENS_FACING);
            if (facing != null && facing == CameraCharacteristics.LENS_FACING_BACK) {
                return id;
            }
        }
        return ids.length > 0 ? ids[0] : null;
    }

    private static Size pickSize(Size[] sizes) {
        Size best = null;
        long bestDistance = Long.MAX_VALUE;
        for (Size size : sizes == null ? new Size[0] : sizes) {
            long distance = Math.abs((long) size.getWidth() * size.getHeight() - TARGET_PIXELS);
            if (distance < bestDistance) {
                best = size;
                bestDistance = distance;
            }
        }
        return best;
    }

    private static void createSession(long opened, int[] focusModes) {
        Surface surface = reader.getSurface();
        CameraCaptureSession.StateCallback callback = new CameraCaptureSession.StateCallback() {
            @Override
            public void onConfigured(CameraCaptureSession configured) {
                synchronized (GpuiCamera.class) {
                    if (opened != generation) {
                        configured.close();
                        return;
                    }
                    session = configured;
                    try {
                        CaptureRequest.Builder request =
                                device.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW);
                        request.addTarget(surface);
                        Integer focus = continuousFocus(focusModes);
                        if (focus != null) {
                            request.set(CaptureRequest.CONTROL_AF_MODE, focus);
                        }
                        configured.setRepeatingRequest(request.build(), null, handler);
                    } catch (CameraAccessException | IllegalStateException e) {
                        fail("Starting the camera failed: " + e.getMessage());
                    }
                }
            }

            @Override
            public void onConfigureFailed(CameraCaptureSession failed) {
                synchronized (GpuiCamera.class) {
                    if (opened == generation) {
                        fail("Configuring the camera failed");
                    }
                }
            }
        };
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                device.createCaptureSession(new SessionConfiguration(
                        SessionConfiguration.SESSION_REGULAR,
                        Collections.singletonList(new OutputConfiguration(surface)),
                        handler::post,
                        callback));
            } else {
                createSessionBeforeP(surface, callback);
            }
        } catch (CameraAccessException | IllegalStateException e) {
            fail("Starting the camera failed: " + e.getMessage());
        }
    }

    @SuppressWarnings("deprecation")
    private static void createSessionBeforeP(
            Surface surface, CameraCaptureSession.StateCallback callback)
            throws CameraAccessException {
        device.createCaptureSession(Collections.singletonList(surface), callback, handler);
    }

    /** Continuous autofocus for still pictures, else for video, else none. */
    private static Integer continuousFocus(int[] modes) {
        Integer video = null;
        for (int mode : modes == null ? new int[0] : modes) {
            if (mode == CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE) {
                return mode;
            }
            if (mode == CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO) {
                video = mode;
            }
        }
        return video;
    }

    private static synchronized void onImageAvailable(ImageReader from) {
        if (from != reader) {
            return;
        }
        Image image = from.acquireLatestImage();
        if (image == null) {
            return;
        }
        try {
            Image.Plane[] planes = image.getPlanes();
            nativeOnFrame(image.getWidth(), image.getHeight(), rotation(), front,
                    planes[0].getBuffer(), planes[0].getRowStride(), planes[0].getPixelStride(),
                    planes[1].getBuffer(), planes[2].getBuffer(),
                    planes[1].getRowStride(), planes[1].getPixelStride());
        } finally {
            image.close();
        }
    }

    /**
     * The clockwise rotation that turns a frame upright on the screen: the sensor's
     * orientation less the display's rotation for a back camera, plus it for a front one,
     * as in the {@code android.hardware.Camera.setDisplayOrientation} sample.
     */
    private static int rotation() {
        int degrees = displayRotation() * 90;
        return front
                ? (sensorOrientation + degrees) % 360
                : (sensorOrientation - degrees + 360) % 360;
    }

    @SuppressWarnings("deprecation")
    private static int displayRotation() {
        Display display = Build.VERSION.SDK_INT >= Build.VERSION_CODES.R
                ? activity.getDisplay()
                : activity.getWindowManager().getDefaultDisplay();
        return display == null ? Surface.ROTATION_0 : display.getRotation();
    }

    /** Close the camera and report `message`; frames are no longer wanted. */
    private static void fail(String message) {
        Log.w(TAG, message);
        wanted = false;
        close();
        nativeOnError(message);
    }

    private static void close() {
        generation++;
        if (session != null) {
            session.close();
            session = null;
        }
        if (device != null) {
            device.close();
            device = null;
        }
        if (reader != null) {
            reader.close();
            reader = null;
        }
        if (thread != null) {
            thread.quitSafely();
            thread = null;
            handler = null;
        }
    }

    private static native void nativeOnFrame(int width, int height, int rotation,
            boolean mirrored, ByteBuffer y, int yRowStride, int yPixelStride,
            ByteBuffer u, ByteBuffer v, int uvRowStride, int uvPixelStride);

    private static native void nativeOnError(String message);
}
