package app.drin.editor;

import android.content.ContentResolver;
import android.database.Cursor;
import android.net.Uri;
import android.provider.OpenableColumns;
import java.io.FileNotFoundException;
import java.io.InputStream;

/** A temporary grant for one provider document. These methods run on Drin's file worker. */
public final class SelectedDocument {
    private final ContentResolver resolver;
    private final Uri uri;

    SelectedDocument(ContentResolver resolver, Uri uri) {
        this.resolver = resolver;
        this.uri = uri;
    }

    public String displayName() {
        String[] columns = {OpenableColumns.DISPLAY_NAME};
        try (Cursor cursor = resolver.query(uri, columns, null, null, null)) {
            if (cursor != null && cursor.moveToFirst()) {
                int nameIndex = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                if (nameIndex >= 0) {
                    return cursor.getString(nameIndex);
                }
            }
        } catch (RuntimeException ignored) {
            // A provider can supply a readable stream without exposing metadata.
        }
        return null;
    }

    public InputStream openInput() throws FileNotFoundException {
        InputStream stream = resolver.openInputStream(uri);
        if (stream == null) {
            throw new FileNotFoundException("Document provider did not return a stream");
        }
        return stream;
    }
}
