// Modified by Proscenium: see the README of the vendored gpui-mobile.
package dev.gpui.mobile;

import android.app.Activity;
import android.content.Intent;
import android.content.pm.PackageManager;

import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/**
 * Runtime permissions for the native side ({@code permissions.rs}), one permission at a
 * time.
 *
 * <p>NativeActivity does not receive onRequestPermissionsResult, so a request starts the
 * translucent {@link GpuiPermissionActivity}, which asks and hands the answer back.</p>
 */
public final class GpuiPermissions {

    /**
     * How long the helper activity has to start. Android does not start an activity for
     * an app that has just left the foreground, and the request would otherwise wait
     * forever, holding up every later one.
     */
    private static final long START_TIMEOUT_SECONDS = 5;

    /** Status values, as {@code permissions.rs} reads them. */
    private static final int STATUS_GRANTED = 0;
    private static final int STATUS_DENIED = 1;
    private static final int STATUS_PERMANENTLY_DENIED = 2;

    /** Whether {@code permission} is granted: 0 granted, 1 not granted. */
    public static int checkPermission(Activity activity, String permission) {
        return activity.checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED
                ? STATUS_GRANTED
                : STATUS_DENIED;
    }

    /**
     * Ask the user for {@code permission} unless it is granted, blocking until the user
     * answered: 0 granted, 1 denied, 2 denied with the dialog no longer shown. Must not be
     * called on the main thread or the thread that runs the native event loop.
     */
    public static int requestPermission(Activity activity, String permission) {
        if (checkPermission(activity, permission) == STATUS_GRANTED) {
            return STATUS_GRANTED;
        }
        CountDownLatch latch = new CountDownLatch(1);
        GpuiPermissionActivity.sLatch = latch;
        GpuiPermissionActivity.sPermission = permission;
        GpuiPermissionActivity.sResult = PackageManager.PERMISSION_DENIED;
        GpuiPermissionActivity.sStarted = false;
        activity.startActivity(new Intent(activity, GpuiPermissionActivity.class));
        try {
            // Once the activity started, the user is being asked: wait for the answer.
            while (!latch.await(START_TIMEOUT_SECONDS, TimeUnit.SECONDS)) {
                if (!GpuiPermissionActivity.sStarted) {
                    // Not shown: an activity starting later finds no permission to ask
                    // for and ends.
                    GpuiPermissionActivity.sPermission = null;
                    GpuiPermissionActivity.sLatch = null;
                    return STATUS_DENIED;
                }
            }
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
        if (GpuiPermissionActivity.sResult == PackageManager.PERMISSION_GRANTED) {
            return STATUS_GRANTED;
        }
        // After a denial Android shows a rationale only while it would still show the
        // dialog again.
        return activity.shouldShowRequestPermissionRationale(permission)
                ? STATUS_DENIED
                : STATUS_PERMANENTLY_DENIED;
    }

    private GpuiPermissions() {}
}
