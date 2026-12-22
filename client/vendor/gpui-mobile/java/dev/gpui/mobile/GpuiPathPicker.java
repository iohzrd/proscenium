// Modified by Proscenium: see the README of the vendored gpui-mobile.
package dev.gpui.mobile;

import android.app.Activity;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;
import android.os.Looper;
import android.os.ParcelFileDescriptor;
import android.provider.DocumentsContract;
import android.provider.OpenableColumns;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.util.ArrayList;
import java.util.UUID;
import java.util.concurrent.CountDownLatch;

/**
 * GPUI file prompts import SAF documents into cache before releasing URI access.
 * Each picked document is copied into a directory of its own in the cache directory,
 * which the app removes with removeCopy once it is done with it; the first prompt of a
 * process removes the copies earlier processes left. Saving creates a document with
 * ACTION_CREATE_DOCUMENT and hands back a file descriptor open on it for writing.
 */
public final class GpuiPathPicker extends Activity {
    private static final int PICK_FILES = 9010;
    private static final int CREATE_DOCUMENT = 9011;
    private static final String IMPORT_PREFIX = "gpui-import-";
    private static Request pending;
    private static boolean earlierCopiesRemoved;
    private Request request;

    private static final class Request {
        final CountDownLatch done = new CountDownLatch(1);
        final boolean multiple;
        /** The most bytes a picked document may have; a larger one is not copied. */
        final long maxSize;
        /** The suggested name and the MIME type of a document to create, or null. */
        final String createName;
        final String createType;
        String[] paths;
        int fd = -1;
        Exception error;

        Request(boolean multiple, long maxSize) {
            this.multiple = multiple;
            this.maxSize = maxSize;
            this.createName = null;
            this.createType = null;
        }

        Request(String createName, String createType) {
            this.multiple = false;
            this.maxSize = Long.MAX_VALUE;
            this.createName = createName;
            this.createType = createType;
        }

        boolean creates() { return createType != null; }

        synchronized boolean complete(String[] paths, int fd, Exception error) {
            if (done.getCount() == 0) return false;
            this.paths = paths;
            this.fd = fd;
            this.error = error;
            done.countDown();
            return true;
        }

        boolean complete(String[] paths, Exception error) { return complete(paths, -1, error); }
    }

    /**
     * Called by a Rust worker, never the UI or GPUI event thread. A document of more than
     * {@code maxSize} bytes fails the prompt without being copied, as far as its provider
     * tells its size, else once the copy passes it.
     */
    public static String[] openFiles(Activity activity, boolean multiple, long maxSize)
            throws Exception {
        removeEarlierCopies(activity);
        return run(activity, new Request(multiple, maxSize)).paths;
    }

    /**
     * Removes the copy at `path` that openFiles returned, with its directory. Returns
     * whether it was removed; a path that is not such a copy is left alone.
     */
    public static boolean removeCopy(Activity activity, String path) {
        File directory = new File(path).getParentFile();
        if (directory == null || !directory.getName().startsWith(IMPORT_PREFIX)) return false;
        try {
            File parent = directory.getCanonicalFile().getParentFile();
            if (parent == null || !parent.equals(activity.getCacheDir().getCanonicalFile())) {
                return false;
            }
        } catch (IOException error) {
            return false;
        }
        return removeImport(directory);
    }

    /**
     * Removes the copies of earlier processes, once, before this process makes any:
     * Android stops the app without letting it remove them.
     */
    private static void removeEarlierCopies(Activity activity) {
        synchronized (GpuiPathPicker.class) {
            if (earlierCopiesRemoved) return;
            earlierCopiesRemoved = true;
        }
        File[] directories = activity.getCacheDir().listFiles(
                file -> file.isDirectory() && file.getName().startsWith(IMPORT_PREFIX));
        if (directories == null) return;
        for (File directory : directories) removeImport(directory);
    }

    /** Removes an import directory and the file in it. */
    private static boolean removeImport(File directory) {
        File[] files = directory.listFiles();
        if (files != null) {
            for (File file : files) file.delete();
        }
        return directory.delete();
    }

    /**
     * Asks where to save a new document of the MIME type `type`, suggesting `name`,
     * and returns a file descriptor open on it for writing (mode "wt"), which the
     * caller owns, or -1 when the user cancels. Called by a Rust worker, never the UI
     * or GPUI event thread.
     */
    public static int createDocument(Activity activity, String name, String type)
            throws Exception {
        return run(activity, new Request(name, type)).fd;
    }

    private static Request run(Activity activity, Request current) throws Exception {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            throw new IllegalStateException("File prompts must run on a worker thread");
        }
        synchronized (GpuiPathPicker.class) {
            if (pending != null) throw new IllegalStateException("A file picker is already open");
            pending = current;
        }
        try {
            activity.runOnUiThread(() -> {
                try {
                    activity.startActivity(new Intent(activity, GpuiPathPicker.class));
                } catch (Exception error) {
                    current.complete(null, error);
                }
            });
            current.done.await();
            if (current.error != null) throw current.error;
            return current;
        } finally {
            synchronized (GpuiPathPicker.class) {
                if (pending == current) pending = null;
            }
        }
    }

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        synchronized (GpuiPathPicker.class) { request = pending; }
        // After process death the original GPUI request no longer exists.
        if (request == null) { finish(); return; }
        if (state != null) return;
        if (request.creates()) {
            Intent intent = new Intent(Intent.ACTION_CREATE_DOCUMENT);
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            intent.setType(request.createType);
            intent.putExtra(Intent.EXTRA_TITLE, request.createName);
            try {
                startActivityForResult(intent, CREATE_DOCUMENT);
            } catch (Exception error) {
                request.complete(null, error);
                finish();
            }
            return;
        }
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.setType("*/*");
        intent.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, request.multiple);
        intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        try {
            startActivityForResult(intent, PICK_FILES);
        } catch (Exception error) {
            request.complete(null, error);
            finish();
        }
    }

    @Override protected void onActivityResult(int code, int result, Intent data) {
        super.onActivityResult(code, result, data);
        if (code == CREATE_DOCUMENT && request != null) {
            created(result == RESULT_OK && data != null ? data.getData() : null);
            return;
        }
        if (code != PICK_FILES || request == null) return;
        if (result != RESULT_OK || data == null) {
            request.complete(null, null);
            finish();
            return;
        }
        ArrayList<Uri> uris = new ArrayList<>();
        if (data.getClipData() != null) {
            for (int i = 0; i < data.getClipData().getItemCount(); i++) {
                Uri uri = data.getClipData().getItemAt(i).getUri();
                if (uri != null) uris.add(uri);
            }
        } else if (data.getData() != null) {
            uris.add(data.getData());
        }
        // Keep this Activity (and its temporary URI grants) alive while reading.
        // Files from remote providers can be large, so copying cannot run on UI.
        new Thread(() -> {
            ArrayList<File> imported = new ArrayList<>();
            try {
                for (Uri uri : uris) imported.add(importFile(uri));
                String[] paths = new String[imported.size()];
                for (int i = 0; i < paths.length; i++) paths[i] = imported.get(i).getAbsolutePath();
                // A request already answered, as when the activity was destroyed, takes
                // no paths, so nothing would remove the copies.
                if (!request.complete(paths, null)) {
                    for (File file : imported) removeImport(file.getParentFile());
                }
            } catch (Exception error) {
                for (File file : imported) removeImport(file.getParentFile());
                request.complete(null, error);
            } finally {
                runOnUiThread(this::finish);
            }
        }, "gpui-file-import").start();
    }

    /** Opens the document the user created, off the UI thread, as a provider may be slow. */
    private void created(Uri uri) {
        if (uri == null) {
            request.complete(null, null);
            finish();
            return;
        }
        new Thread(() -> {
            try {
                ParcelFileDescriptor file = getContentResolver().openFileDescriptor(uri, "wt");
                if (file == null) throw new IOException("Could not open the new document");
                int fd = file.detachFd();
                if (request.complete(null, fd, null)) return;
                // The prompt ended meanwhile (the activity went away): nobody takes the fd.
                ParcelFileDescriptor.adoptFd(fd).close();
                throw new IOException("The save prompt ended before the document was opened");
            } catch (Exception error) {
                // Remove the empty document that will not be written.
                try {
                    DocumentsContract.deleteDocument(getContentResolver(), uri);
                } catch (Exception ignored) {
                }
                request.complete(null, error);
            } finally {
                runOnUiThread(this::finish);
            }
        }, "gpui-document-create").start();
    }

    private File importFile(Uri uri) throws IOException {
        String name = null;
        long size = -1;
        try (Cursor cursor = getContentResolver().query(uri,
                new String[] { OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE },
                null, null, null)) {
            if (cursor != null && cursor.moveToFirst()) {
                name = cursor.getString(0);
                if (!cursor.isNull(1)) size = cursor.getLong(1);
            }
        }
        long maxSize = request.maxSize;
        if (size > maxSize) throw tooLarge(name, maxSize);
        // Keep the original extension and Unicode filename for attachment checks,
        // but never allow a provider's display name to escape the import directory.
        if (name == null || name.isEmpty()) name = uri.getLastPathSegment();
        if (name == null) name = "attachment";
        name = name.replace('/', '_').replace('\\', '_').replace('\0', '_');
        if (name.isEmpty() || name.equals(".") || name.equals("..")) name = "attachment";
        File directory = new File(getCacheDir(), IMPORT_PREFIX + UUID.randomUUID());
        if (!directory.mkdir()) throw new IOException("Could not create import directory");
        File file = new File(directory, name);
        try (InputStream input = getContentResolver().openInputStream(uri);
             FileOutputStream output = new FileOutputStream(file)) {
            if (input == null) throw new IOException("Could not read selected document");
            byte[] buffer = new byte[64 * 1024];
            int count;
            long copied = 0;
            while ((count = input.read(buffer)) != -1) {
                copied += count;
                if (copied > maxSize) throw tooLarge(name, maxSize);
                output.write(buffer, 0, count);
            }
        } catch (Exception error) {
            file.delete();
            directory.delete();
            throw error;
        }
        return file;
    }

    private static IOException tooLarge(String name, long maxSize) {
        long megabytes = maxSize / (1024 * 1024);
        return new IOException((name == null ? "The file" : name)
                + " is larger than " + megabytes + " MB");
    }

    @Override protected void onDestroy() {
        if (isFinishing() && request != null) request.complete(null, null);
        super.onDestroy();
    }
}
