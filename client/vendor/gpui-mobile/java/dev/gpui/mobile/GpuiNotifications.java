// Modified by Proscenium: see the README of the vendored gpui-mobile.
package dev.gpui.mobile;

import android.app.Activity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.os.Build;

/**
 * System notifications for the native side ({@code notifications.rs}), one per tag: a
 * notification posted with the tag of a shown one replaces it.
 */
public final class GpuiNotifications {

    private static final String CHANNEL_ID = "default";
    private static final String CHANNEL_NAME = "Default";
    /** The id every notification is posted with; the tag tells them apart. */
    private static final int ID = 0;
    /** The name of the app's own drawable for the status bar, if it has one. */
    private static final String SMALL_ICON = "ic_notification";
    /**
     * The extra of the intent a tap on a notification opens the app with: the
     * notification's tag, which the native side reports to GPUI's
     * {@code on_system_notification_response}.
     */
    public static final String EXTRA_TAG = "dev.gpui.mobile.NOTIFICATION_TAG";

    /**
     * The icon of the app's notifications in the status bar: its drawable
     * {@code ic_notification}, or a system icon if it has none.
     */
    static int smallIcon(Context context) {
        int icon = context.getResources().getIdentifier(
                SMALL_ICON, "drawable", context.getPackageName());
        return icon != 0 ? icon : android.R.drawable.ic_dialog_info;
    }

    /** Post a notification that reopens the app when tapped, telling it the tag. */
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
                .addCategory(Intent.CATEGORY_LAUNCHER)
                .putExtra(EXTRA_TAG, tag);
        // Pending intents that differ only in their extras are one, and one posted later
        // would replace the earlier one's tag: the identifier keeps each tag's apart
        // (from Android 10), and before it the request code does, unless two tags hash
        // alike. Not the data URI, which the app reads as a link that was opened.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            open.setIdentifier(tag);
        }
        PendingIntent onTap = PendingIntent.getActivity(activity, tag.hashCode(), open,
                PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        Notification notification = new Notification.Builder(activity, CHANNEL_ID)
                .setSmallIcon(smallIcon(activity))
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
