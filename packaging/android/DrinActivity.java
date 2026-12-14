package app.drin.editor;

import android.app.NativeActivity;
import android.content.Intent;
import android.graphics.Insets;
import android.os.Build;
import android.os.Bundle;
import android.net.Uri;
import android.view.View;
import android.view.Window;
import android.view.WindowInsets;
import java.lang.ref.WeakReference;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ExecutionException;

/** Keeps the native drawing surface inside the system bars and display cutouts. */
public final class DrinActivity extends NativeActivity {
    private static final int OPEN_DOCUMENT = 10;
    private static volatile WeakReference<DrinActivity> current = new WeakReference<>(null);
    // The UI thread owns this reference. The native file worker waits only on the future.
    private CompletableFuture<SelectedDocument> pendingDocument;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        current = new WeakReference<>(this);
        if (Build.VERSION.SDK_INT >= 30) {
            fitNativeContent(getWindow());
        }
    }

    /** Called on the native file worker. Selection is read-only and limited to one URI. */
    public static SelectedDocument pickDocument() throws InterruptedException, ExecutionException {
        DrinActivity activity = current.get();
        if (activity == null) {
            throw new IllegalStateException("Drin activity unavailable");
        }
        CompletableFuture<SelectedDocument> result = new CompletableFuture<>();
        activity.runOnUiThread(() -> activity.launchPicker(result));
        return result.get();
    }

    @SuppressWarnings("deprecation") // NativeActivity does not provide the AndroidX activity-result registry.
    private void launchPicker(CompletableFuture<SelectedDocument> result) {
        if (isFinishing() || isDestroyed() || pendingDocument != null) {
            result.completeExceptionally(new IllegalStateException("Drin picker unavailable"));
            return;
        }
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT)
                .addCategory(Intent.CATEGORY_OPENABLE)
                .setType("*/*")
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        pendingDocument = result;
        try {
            startActivityForResult(intent, OPEN_DOCUMENT);
        } catch (RuntimeException error) {
            pendingDocument = null;
            result.completeExceptionally(error);
        }
    }

    @Override
    protected void onActivityResult(int request, int resultCode, Intent data) {
        super.onActivityResult(request, resultCode, data);
        if (request != OPEN_DOCUMENT || pendingDocument == null) {
            return;
        }
        CompletableFuture<SelectedDocument> result = pendingDocument;
        pendingDocument = null;
        if (resultCode != RESULT_OK) {
            result.complete(null);
            return;
        }
        Uri uri = data == null ? null : data.getData();
        if (uri == null || !"content".equals(uri.getScheme())) {
            result.completeExceptionally(new IllegalArgumentException("Invalid document selection"));
            return;
        }
        result.complete(new SelectedDocument(getContentResolver(), uri));
    }

    @Override
    protected void onDestroy() {
        if (current.get() == this) {
            current.clear();
        }
        if (pendingDocument != null) {
            pendingDocument.complete(null);
            pendingDocument = null;
        }
        super.onDestroy();
    }

    @SuppressWarnings("deprecation") // Android 11–14 need to opt into app-managed insets.
    private static void fitNativeContent(Window window) {
        View content = window.findViewById(android.R.id.content);
        if (content == null) {
            return;
        }
        window.setDecorFitsSystemWindows(false);
        View decor = window.getDecorView();
        decor.setOnApplyWindowInsetsListener((view, insets) -> {
            int obstacles = WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout() | WindowInsets.Type.ime();
            Insets edges = insets.getInsets(obstacles);
            content.setPadding(edges.left, edges.top, edges.right, edges.bottom);
            // NativeActivity reports its laid-out child as the native content rectangle.
            return WindowInsets.CONSUMED;
        });
        decor.requestApplyInsets();
    }
}
