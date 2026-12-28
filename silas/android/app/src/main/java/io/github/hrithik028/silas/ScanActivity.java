package io.github.hrithik028.silas;

import android.view.Gravity;
import android.widget.FrameLayout;
import android.widget.TextView;
import androidx.core.graphics.Insets;
import androidx.core.view.ViewCompat;
import androidx.core.view.WindowInsetsCompat;
import com.journeyapps.barcodescanner.CaptureActivity;
import com.journeyapps.barcodescanner.DecoratedBarcodeView;

/** The camera screen for the pairing code. */
public final class ScanActivity extends CaptureActivity {
    @Override
    protected DecoratedBarcodeView initializeContent() {
        DecoratedBarcodeView view = super.initializeContent();
        TextView prompt = view.getStatusView();
        int gap = Math.round(24 * getResources().getDisplayMetrics().density);
        prompt.setTextSize(18);
        prompt.setGravity(Gravity.CENTER);
        prompt.setBackgroundColor(0x99000000);
        prompt.setLayoutParams(new FrameLayout.LayoutParams(FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.WRAP_CONTENT, Gravity.TOP));
        prompt.setPadding(gap, gap, gap, gap);
        // The library draws its words under Android's own bars.
        ViewCompat.setOnApplyWindowInsetsListener(view, (all, insets) -> {
            Insets edge = insets.getInsets(WindowInsetsCompat.Type.systemBars() | WindowInsetsCompat.Type.displayCutout());
            prompt.setPadding(gap + edge.left, gap + edge.top, gap + edge.right, gap);
            return insets;
        });
        return view;
    }
}
