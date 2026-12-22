// Modified by Proscenium: see the README of the vendored gpui-mobile.
package dev.gpui.mobile;

import android.app.Activity;
import android.content.pm.PackageManager;
import android.os.Bundle;

import java.util.concurrent.CountDownLatch;

/**
 * Translucent activity that asks for one runtime permission on behalf of
 * {@link GpuiPermissions}, since NativeActivity does not receive
 * onRequestPermissionsResult.
 */
public class GpuiPermissionActivity extends Activity {

    private static final int REQUEST_CODE = 9002;
    private static final String KEY_WAITING = "gpui_waiting_for_permission";

    /** Released once the answer is in {@link #sResult}. */
    static volatile CountDownLatch sLatch;
    /** The permission to ask for. */
    static volatile String sPermission;
    /** {@code PackageManager.PERMISSION_GRANTED} or {@code PERMISSION_DENIED}. */
    static volatile int sResult = PackageManager.PERMISSION_DENIED;
    /** Whether the activity of the request in progress started. */
    static volatile boolean sStarted;

    private boolean mWaiting;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        sStarted = true;
        if (savedInstanceState != null && savedInstanceState.getBoolean(KEY_WAITING, false)) {
            // Recreated while the dialog is shown: the system delivers the answer to this
            // instance.
            mWaiting = true;
            return;
        }
        String permission = sPermission;
        if (permission == null) {
            finish();
            return;
        }
        mWaiting = true;
        requestPermissions(new String[] {permission}, REQUEST_CODE);
    }

    @Override
    protected void onSaveInstanceState(Bundle outState) {
        super.onSaveInstanceState(outState);
        outState.putBoolean(KEY_WAITING, mWaiting);
    }

    @Override
    public void onRequestPermissionsResult(
            int requestCode, String[] permissions, int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        // A dismissed dialog delivers no results, which counts as denied.
        if (requestCode == REQUEST_CODE && grantResults.length > 0) {
            sResult = grantResults[0];
        }
        release();
        finish();
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
        // An activity that ends without an answer releases the caller too, unless it is
        // only being recreated.
        if (isFinishing()) {
            release();
        }
    }

    /** Release the waiting caller, once. */
    private void release() {
        mWaiting = false;
        sPermission = null;
        CountDownLatch latch = sLatch;
        sLatch = null;
        if (latch != null) {
            latch.countDown();
        }
    }
}
