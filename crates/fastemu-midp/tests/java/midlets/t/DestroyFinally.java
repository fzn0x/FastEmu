package t;

import javax.microedition.midlet.MIDlet;

/**
 * A destroyApp that throws, and whose finally block then counts in a loop
 * for ever: the loop runs inside an exception handler.
 */
public class DestroyFinally extends MIDlet {
    static volatile int turns;

    protected void startApp() {
        System.out.println("startApp");
    }

    protected void pauseApp() {}

    protected void destroyApp(boolean unconditional) {
        System.out.println("destroyApp " + unconditional);
        try {
            throw new RuntimeException("destroyApp gives up");
        } finally {
            while (true) {
                turns++;
            }
        }
    }
}
