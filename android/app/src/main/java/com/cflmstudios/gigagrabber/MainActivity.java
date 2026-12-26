package com.cflmstudios.gigagrabber;

import android.Manifest;
import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.provider.DocumentsContract;

import io.github.santuzius.icedandroid.IcedActivity;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;

/** Adds the pickers and background downloads to iced's activity. Rust calls the methods that are not private. */
public class MainActivity extends IcedActivity {

    private static final int PICK_FOLDER = 1;
    private static final int PICK_TEXT_FILE = 2;
    private static final int ALLOW_NOTIFICATIONS = 3;

    private static final String STORAGE = "com.android.externalstorage.documents";

    private static Context appContext;
    /** The activity on screen, if there is one. */
    private static Activity current;
    private static boolean askedForNotifications;

    /** The folder's path, or why it cannot be used. Both are null when the user cancelled. */
    static native void nativeFolderPicked(String path, String error);

    /** The file's contents, or why it cannot be read. Both are null when the user cancelled. */
    static native void nativeTextFilePicked(byte[] contents, String error);

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        appContext = getApplicationContext();
        super.onCreate(savedInstanceState);
    }

    @Override
    protected void onStart() {
        super.onStart();
        current = this;
        BackgroundTransfers.clearInterruption(this);
    }

    @Override
    protected void onStop() {
        if (current == this) {
            current = null;
        }
        super.onStop();
    }

    void pickFolder() {
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE);
        intent.putExtra(DocumentsContract.EXTRA_INITIAL_URI,
                DocumentsContract.buildDocumentUri(STORAGE, "primary:" + Environment.DIRECTORY_DOWNLOADS));
        startActivityForResult(intent, PICK_FOLDER);
    }

    void pickTextFile() {
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.setType("text/*");
        startActivityForResult(intent, PICK_TEXT_FILE);
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        Uri picked = result == RESULT_OK && data != null ? data.getData() : null;

        if (request == PICK_FOLDER) {
            if (picked == null) {
                nativeFolderPicked(null, null);
            } else {
                String path = writablePath(picked);
                nativeFolderPicked(path, path != null ? null
                        : "Android only lets apps save in folders inside Download or Documents. Choose or create a folder there.");
            }
        } else if (request == PICK_TEXT_FILE) {
            if (picked == null) {
                nativeTextFilePicked(null, null);
            } else {
                new Thread(() -> readTextFile(picked)).start();
            }
        }
    }

    /**
     * Downloads are written as ordinary files, so they can be resumed. Without a permission Android
     * allows that only inside these two folders of the internal storage or an SD card.
     */
    private static String writablePath(Uri tree) {
        if (!STORAGE.equals(tree.getAuthority())) {
            return null;
        }
        String[] document = DocumentsContract.getTreeDocumentId(tree).split(":", 2);
        String volume = document[0];
        String folder = document.length > 1 ? document[1] : "";
        // Some versions name the Documents folder as if it were a volume.
        if (volume.equals("home")) {
            volume = "primary";
            folder = Environment.DIRECTORY_DOCUMENTS + "/" + folder;
        }

        String top = folder.split("/", 2)[0];
        if (!top.equals(Environment.DIRECTORY_DOWNLOADS) && !top.equals(Environment.DIRECTORY_DOCUMENTS)) {
            return null;
        }
        File root = volume.equals("primary")
                ? Environment.getExternalStorageDirectory()
                : new File("/storage", volume);
        return new File(root, folder).getPath();
    }

    private void readTextFile(Uri file) {
        try (InputStream input = getContentResolver().openInputStream(file)) {
            if (input == null) {
                throw new IOException("the app that provides it has stopped");
            }
            ByteArrayOutputStream contents = new ByteArrayOutputStream();
            byte[] buffer = new byte[8192];
            for (int length; (length = input.read(buffer)) != -1; ) {
                contents.write(buffer, 0, length);
            }
            nativeTextFilePicked(contents.toByteArray(), null);
        } catch (IOException | SecurityException error) {
            nativeTextFilePicked(null, "Failed to open file: " + error.getMessage());
        }
    }

    /** Null when no download runs. Works without an activity, because downloads outlive it. */
    static void reportTransfers(String description) {
        BackgroundTransfers.report(appContext, description);
    }

    /** Downloads also continue in the background without the permission, only out of sight. */
    static void askForNotifications() {
        if (Build.VERSION.SDK_INT < 33 || current == null || askedForNotifications) {
            return;
        }
        askedForNotifications = true;
        if (current.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            current.requestPermissions(new String[]{Manifest.permission.POST_NOTIFICATIONS}, ALLOW_NOTIFICATIONS);
        }
    }
}
