// Modified by Proscenium: see the README of the vendored gpui-mobile.
package dev.gpui.mobile;

import android.app.Activity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Intent;

/**
 * System notifications for the native side ({@code notifications.rs}), one per tag: a
 * notification posted with the tag of a shown one replaces it.
 */
public final class GpuiNotifications {

    private static final String CHANNEL_ID = "default";
    private static final String CHANNEL_NAME = "Default";
    /** The id every notification is posted with; the tag tells them apart. */
    private static final int ID = 0;

    /** Post a notification that reopens the app when tapped. */
    public static void show(Activity activity, String tag, String title, String body) {
        NotificationManager manager = activity.getSystemService(NotificationManager.class);
        if (manager == null) {
            return;
        }
        // Creating a channel that exists changes nothing.
        manager.createNotificationChannel(new NotificationChannel(
                CHANNEL_ID, CHANNEL_NAME, NotificationManager.IMPORTANCE_DEFAULT));
        Intent open = new Intent(activity, activity.getClass())
                .setAction(Intent.ACTION_MAIN)
                .addCategory(Intent.CATEGORY_LAUNCHER);
        PendingIntent onTap = PendingIntent.getActivity(activity, 0, open,
                PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        Notification notification = new Notification.Builder(activity, CHANNEL_ID)
                .setSmallIcon(android.R.drawable.ic_dialog_info)
                .setContentTitle(title)
                .setContentText(body)
                .setContentIntent(onTap)
                .setAutoCancel(true)
                .build();
        manager.notify(tag, ID, notification);
    }

    /** Remove the notification posted with {@code tag}, if it is still shown. */
    public static void cancel(Activity activity, String tag) {
        NotificationManager manager = activity.getSystemService(NotificationManager.class);
        if (manager != null) {
            manager.cancel(tag, ID);
        }
    }

    private GpuiNotifications() {}
}
