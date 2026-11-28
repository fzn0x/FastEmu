package t;

import javax.microedition.midlet.MIDlet;

/** A destroyApp that never returns: it counts in a loop for ever. */
public class DestroyLoop extends MIDlet {
    static volatile int turns;

    protected void startApp() {
        System.out.println("startApp");
    }

    protected void pauseApp() {}

    protected void destroyApp(boolean unconditional) {
        System.out.println("destroyApp " + unconditional);
        while (true) {
            turns++;
        }
    }
}
