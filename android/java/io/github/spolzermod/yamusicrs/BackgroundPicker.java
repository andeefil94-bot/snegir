package io.github.andeefil94.snegir;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Canvas;
import android.graphics.Movie;
import android.media.MediaMetadataRetriever;
import android.net.Uri;
import android.os.Bundle;
import android.widget.Toast;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;

public final class BackgroundPicker extends Activity {
    private static final String PREF = "snegir_background";
    private static final long LIMIT = 150L * 1024 * 1024;
    private static String loaded = "";
    private static Bitmap still;
    private static Movie movie;
    private static MediaMetadataRetriever video;
    private static long videoDuration;

    public static void pick(Activity activity) {
        activity.runOnUiThread(() -> activity.startActivity(new Intent(activity, BackgroundPicker.class)));
    }
    public static void clear(Activity activity) {
        activity.getSharedPreferences(PREF, MODE_PRIVATE).edit().clear().apply();
        synchronized (BackgroundPicker.class) { reset(); }
    }
    private static void reset() {
        if (video != null) { try { video.release(); } catch (Exception ignored) {} }
        video = null; movie = null; still = null; loaded = ""; videoDuration = 0;
    }
    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        if (state == null) {
            Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            intent.setType("*/*");
            intent.putExtra(Intent.EXTRA_MIME_TYPES, new String[]{"image/*", "video/*"});
            try { startActivityForResult(intent, 42); }
            catch (Exception e) { Toast.makeText(this, "Не удалось открыть выбор файла", Toast.LENGTH_LONG).show(); finish(); }
        }
    }
    @Override protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request != 42 || result != RESULT_OK || data == null || data.getData() == null) { finish(); return; }
        Uri uri = data.getData();
        String mime = getContentResolver().getType(uri);
        if (mime == null || !(mime.startsWith("image/") || mime.startsWith("video/"))) {
            Toast.makeText(this, "Выберите фото, GIF или видео", Toast.LENGTH_LONG).show(); finish(); return;
        }
        new Thread(() -> {
            File tmp = new File(getFilesDir(), "background-" + System.nanoTime());
            try (InputStream in = getContentResolver().openInputStream(uri); FileOutputStream out = new FileOutputStream(tmp)) {
                if (in == null) throw new Exception();
                byte[] buf = new byte[65536]; long size = 0; int n;
                while ((n = in.read(buf)) != -1) { size += n; if (size > LIMIT) throw new Exception(); out.write(buf, 0, n); }
                if (size == 0) throw new Exception();
                boolean ok;
                if (mime.startsWith("video/")) {
                    MediaMetadataRetriever r = new MediaMetadataRetriever();
                    try { r.setDataSource(tmp.getAbsolutePath()); Bitmap b = r.getFrameAtTime(0); ok = b != null; if (b != null) b.recycle(); }
                    finally { r.release(); }
                } else if (mime.equalsIgnoreCase("image/gif")) { ok = Movie.decodeFile(tmp.getAbsolutePath()) != null; }
                else { BitmapFactory.Options o = new BitmapFactory.Options(); o.inJustDecodeBounds = true; BitmapFactory.decodeFile(tmp.getAbsolutePath(), o); ok = o.outWidth > 0 && o.outHeight > 0; }
                if (!ok) throw new Exception();
                String previous = getSharedPreferences(PREF, MODE_PRIVATE).getString("path", "");
                getSharedPreferences(PREF, MODE_PRIVATE).edit().putString("path", tmp.getAbsolutePath()).putString("mime", mime).commit();
                synchronized (BackgroundPicker.class) { reset(); }
                if (!previous.isEmpty() && previous.startsWith(getFilesDir().getAbsolutePath() + "/background-")) new File(previous).delete();
                runOnUiThread(() -> Toast.makeText(this, "Фон выбран", Toast.LENGTH_SHORT).show());
            } catch (Exception e) {
                tmp.delete(); runOnUiThread(() -> Toast.makeText(this, "Не удалось открыть файл фона", Toast.LENGTH_LONG).show());
            }
        }).start();
        finish();
    }
    public static synchronized byte[] frame(Activity activity, long elapsedMs) {
        String path = activity.getSharedPreferences(PREF, MODE_PRIVATE).getString("path", "");
        String mime = activity.getSharedPreferences(PREF, MODE_PRIVATE).getString("mime", "");
        if (path == null || path.isEmpty()) { reset(); return null; }
        try {
            if (!path.equals(loaded)) {
                reset(); loaded = path;
                if (mime.startsWith("video/")) {
                    video = new MediaMetadataRetriever(); video.setDataSource(path);
                    String d = video.extractMetadata(MediaMetadataRetriever.METADATA_KEY_DURATION);
                    videoDuration = d == null ? 0 : Long.parseLong(d);
                } else if (mime.equalsIgnoreCase("image/gif")) movie = Movie.decodeFile(path);
                else {
                    BitmapFactory.Options o = new BitmapFactory.Options(); o.inJustDecodeBounds = true; BitmapFactory.decodeFile(path, o);
                    o.inSampleSize = Math.max(1, Math.max(o.outWidth, o.outHeight) / 1024); o.inJustDecodeBounds = false;
                    still = BitmapFactory.decodeFile(path, o);
                }
            }
            Bitmap image = still;
            if (movie != null) {
                int w = movie.width(), h = movie.height();
                if (w <= 0 || h <= 0) return null;
                float scale = Math.min(1f, 768f / Math.max(w, h));
                image = Bitmap.createBitmap(Math.max(1, (int)(w * scale)), Math.max(1, (int)(h * scale)), Bitmap.Config.ARGB_8888);
                Canvas canvas = new Canvas(image); canvas.scale(scale, scale);
                int duration = movie.duration(); movie.setTime(duration > 0 ? (int)(elapsedMs % duration) : 0); movie.draw(canvas, 0, 0);
            } else if (video != null) {
                long time = videoDuration > 0 ? elapsedMs % videoDuration : 0;
                image = android.os.Build.VERSION.SDK_INT >= 27
                    ? video.getScaledFrameAtTime(time * 1000, MediaMetadataRetriever.OPTION_CLOSEST, 768, 768)
                    : video.getFrameAtTime(time * 1000, MediaMetadataRetriever.OPTION_CLOSEST);
            }
            if (image == null) return null;
            ByteArrayOutputStream out = new ByteArrayOutputStream(); image.compress(Bitmap.CompressFormat.JPEG, 78, out);
            if (image != still) image.recycle();
            return out.toByteArray();
        } catch (Exception e) { reset(); return null; }
    }
}
