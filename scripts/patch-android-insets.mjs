import fs from 'node:fs';
import path from 'node:path';

const javaRoot = path.resolve('src-tauri/gen/android/app/src/main/java');

function findMainActivity(dir) {
  if (!fs.existsSync(dir)) return null;
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      const hit = findMainActivity(full);
      if (hit) return hit;
    } else if (entry.isFile() && entry.name === 'MainActivity.kt') {
      return full;
    }
  }
  return null;
}

const target = findMainActivity(javaRoot);
if (!target) {
  console.error(`MainActivity.kt not found under ${javaRoot}`);
  process.exit(1);
}

const existing = fs.readFileSync(target, 'utf8');
const pkgMatch = existing.match(/^\s*package\s+([^\r\n;]+)/m);
const pkg = pkgMatch ? pkgMatch[1].trim() : 'dev.maglev.app';

const kotlin = `package ${pkg}

import android.graphics.Color
import android.os.Bundle
import android.view.View
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat

class MainActivity : TauriActivity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)

    window.decorView.setBackgroundColor(Color.parseColor("#05070A"))
    WindowCompat.getInsetsController(window, window.decorView)?.apply {
      isAppearanceLightStatusBars = false
      isAppearanceLightNavigationBars = false
    }

    val content = findViewById<View>(android.R.id.content)
    ViewCompat.setOnApplyWindowInsetsListener(content) { view, windowInsets ->
      val bars = windowInsets.getInsets(
        WindowInsetsCompat.Type.systemBars() or
          WindowInsetsCompat.Type.displayCutout() or
          WindowInsetsCompat.Type.ime()
      )
      view.setPadding(bars.left, bars.top, bars.right, bars.bottom)
      WindowInsetsCompat.CONSUMED
    }
    ViewCompat.requestApplyInsets(content)
  }
}
`;

fs.writeFileSync(target, kotlin, 'utf8');
console.log(`Patched Android WindowInsets in ${target}`);
