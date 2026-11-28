package m;

import java.util.Timer;
import java.util.TimerTask;
import javax.microedition.midlet.MIDlet;

/**
 * Fills the heap with tiny timer tasks on one timer. The first startApp
 * only prints that it is ready, so the test can measure the host from
 * there; the startApp after a pause and a resume makes the tasks. Every
 * task waits an hour, so each goes at the end of the queue. Prints how
 * many tasks it made and how many bytes of the heap they took.
 */
public class TimerTasks extends MIDlet {
    private boolean ready;

    protected void startApp() {
        if (!ready) {
            ready = true;
            System.out.println("ready");
            return;
        }
        // Room to print in once the tasks have filled the heap.
        byte[] reserve = new byte[64 * 1024];
        Runtime rt = Runtime.getRuntime();
        long before = rt.totalMemory() - rt.freeMemory();
        long full = before;
        boolean refused = false;
        Timer timer = new Timer();
        int made = 0;
        try {
            for (int i = 0; i < 1000000; i++) {
                timer.schedule(new Nothing(), 3600000L);
                made++;
            }
        } catch (OutOfMemoryError e) {
            full = rt.totalMemory() - rt.freeMemory();
            refused = true;
        }
        timer.cancel();
        timer = null;
        reserve = null;
        System.gc();
        System.out.println("timer tasks " + made + (refused ? " then OutOfMemoryError" : " made")
                + " counted " + (full - before));
    }

    protected void pauseApp() {}

    protected void destroyApp(boolean unconditional) {}

    /** A task with nothing of its own: the smallest object a game makes. */
    static class Nothing extends TimerTask {
        public void run() {}
    }
}
