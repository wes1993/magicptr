package io.github.magicptr.acl;

import android.accessibilityservice.AccessibilityService;
import android.graphics.Rect;
import android.util.Log;
import android.view.accessibility.AccessibilityEvent;
import android.view.accessibility.AccessibilityNodeInfo;

import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.charset.StandardCharsets;

/**
 * The accessibility helper: turns a point on screen into a click on the UI element there, for
 * Android TV apps that ignore mouse events. magicptr's helper on the box talks to it over a
 * local socket, one command per line:
 *
 *   click X Y    click the element at X, Y (focus it instead when it cannot be clicked)
 *   focus X Y    only focus the element at X, Y
 *
 * Each command is answered with one word: clicked, focused, noaction, nonode or noroot.
 */
public class AclService extends AccessibilityService {
    private static final String TAG = "MagicAcl";
    /** Where the helper running as shell connects. Loopback only. */
    private static final int PORT = 17877;
    private volatile boolean running = true;

    @Override
    protected void onServiceConnected() {
        super.onServiceConnected();
        Log.i(TAG, "service connected");
        Thread server = new Thread(this::serve, "acl-server");
        server.setDaemon(true);
        server.start();
    }

    private void serve() {
        try (ServerSocket listener = new ServerSocket(PORT, 4, InetAddress.getByName("127.0.0.1"))) {
            Log.i(TAG, "listening on 127.0.0.1:" + PORT);
            while (running) {
                try (Socket client = listener.accept()) {
                    BufferedReader in = new BufferedReader(new InputStreamReader(client.getInputStream(), StandardCharsets.UTF_8));
                    OutputStream out = client.getOutputStream();
                    for (String line; (line = in.readLine()) != null; ) {
                        String reply = handle(line.trim());
                        out.write((reply + "\n").getBytes(StandardCharsets.UTF_8));
                        out.flush();
                    }
                } catch (Exception e) {
                    Log.w(TAG, "client: " + e);
                }
            }
        } catch (Exception e) {
            Log.e(TAG, "server: " + e);
        }
    }

    private String handle(String command) {
        String[] word = command.split(" +");
        if (word.length < 3 || !(word[0].equals("click") || word[0].equals("focus"))) {
            return "unknown";
        }
        try {
            return act(word[0].equals("click"), (int) Float.parseFloat(word[1]), (int) Float.parseFloat(word[2]));
        } catch (NumberFormatException e) {
            return "unknown";
        }
    }

    private String act(boolean click, int x, int y) {
        AccessibilityNodeInfo root = getRootInActiveWindow();
        if (root == null) {
            Log.i(TAG, "no window at " + x + "," + y);
            return "noroot";
        }
        AccessibilityNodeInfo node = deepest(root, x, y);
        if (node == null) {
            Log.i(TAG, "nothing at " + x + "," + y);
            return "nonode";
        }
        Log.i(TAG, (click ? "click " : "focus ") + x + "," + y + ": " + describe(node));
        if (click) {
            AccessibilityNodeInfo target = clickable(node);
            if (target != null) {
                boolean done = target.performAction(AccessibilityNodeInfo.ACTION_CLICK);
                Log.i(TAG, "ACTION_CLICK on " + describe(target) + " -> " + done);
                if (done) {
                    return "clicked";
                }
            }
        }
        if (node.isFocusable() && node.performAction(AccessibilityNodeInfo.ACTION_FOCUS)) {
            Log.i(TAG, "focused " + describe(node));
            return "focused";
        }
        return "noaction";
    }

    private static String describe(AccessibilityNodeInfo node) {
        Rect bounds = new Rect();
        node.getBoundsInScreen(bounds);
        return "{" + node.getPackageName() + " " + node.getClassName()
                + " bounds=" + bounds
                + " clickable=" + node.isClickable()
                + " focusable=" + node.isFocusable()
                + " text=" + node.getText() + "}";
    }

    /** The smallest node drawn at x, y: the last child in a window is the one on top. */
    private static AccessibilityNodeInfo deepest(AccessibilityNodeInfo node, int x, int y) {
        Rect bounds = new Rect();
        node.getBoundsInScreen(bounds);
        if (!bounds.contains(x, y)) {
            return null;
        }
        for (int i = node.getChildCount() - 1; i >= 0; i--) {
            AccessibilityNodeInfo child = node.getChild(i);
            if (child == null) {
                continue;
            }
            AccessibilityNodeInfo found = deepest(child, x, y);
            if (found != null) {
                return found;
            }
        }
        return node;
    }

    /** The node itself or its nearest ancestor that takes a click. */
    private static AccessibilityNodeInfo clickable(AccessibilityNodeInfo node) {
        for (AccessibilityNodeInfo n = node; n != null; n = n.getParent()) {
            if (n.isClickable() && n.isEnabled()) {
                return n;
            }
        }
        return null;
    }

    @Override
    public void onAccessibilityEvent(AccessibilityEvent event) {}

    @Override
    public void onInterrupt() {
        running = false;
    }

    @Override
    public void onDestroy() {
        running = false;
        super.onDestroy();
    }
}
