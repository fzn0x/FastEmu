package t;

import javax.microedition.midlet.MIDlet;

/**
 * Hands String's constructor an array of the wrong type, from a thread of
 * its own. As compiled, the array is a byte[]. The test rewrites the one
 * newarray of this class to make an int[] instead, which javac would
 * refuse and which no verifier stops at run time.
 */
public class WrongArray extends MIDlet implements Runnable {
    protected void startApp() {
        new Thread(this).start();
    }

    public void run() {
        System.out.println("handing over");
        new String(new byte[4]);
        System.out.println("wrong array accepted");
    }

    protected void pauseApp() {}

    protected void destroyApp(boolean unconditional) {}
}
