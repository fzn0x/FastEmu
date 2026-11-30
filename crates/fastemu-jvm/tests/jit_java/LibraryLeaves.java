// The library natives that answer without a native frame, in their leaves,
// from the interpreter and from compiled code, and every way a leaf leaves
// the call to the native's body: a bad index, a null argument, an array
// to grow, a rehash, a key with an equals of its own, a subclass that
// overrides, a monitor another thread holds. Math's abs, max and min, which
// compiled code computes in place, on NaN, -0.0 and the smallest values.
// Each method is called three times, so it runs before and after it
// compiles.

import java.util.Enumeration;
import java.util.Hashtable;
import java.util.Vector;

public class LibraryLeaves {
    // A key with its own equals and hashCode, which the table must call.
    static class LeafPoint {
        final int x;
        final int y;

        LeafPoint(int x, int y) {
            this.x = x;
            this.y = y;
        }

        public boolean equals(Object o) {
            return o instanceof LeafPoint && ((LeafPoint) o).x == x && ((LeafPoint) o).y == y;
        }

        public int hashCode() {
            return x * 31 + y;
        }
    }

    // A vector whose size and addElement a game changed.
    static class LeafCountingVector extends Vector {
        int adds;

        public int size() {
            return super.size() + 1000;
        }

        public void addElement(Object o) {
            adds++;
            super.addElement(o);
        }
    }

    // A vector whose array holds only strings.
    static class LeafStringVector extends Vector {
        LeafStringVector() {
            elementData = new String[4];
        }
    }

    // A table whose get, put and rehash a game changed.
    static class LeafTable extends Hashtable {
        int rehashes;

        public Object get(Object key) {
            Object v = super.get(key);
            return v == null ? "none" : v;
        }

        public Object put(Object key, Object value) {
            return super.put(key, "<" + value + ">");
        }

        protected void rehash() {
            rehashes++;
            super.rehash();
        }
    }

    static String leafMathInts(int round) {
        int[] xs = {Integer.MIN_VALUE, -7 - round, -1, 0, 1, 5 + round, Integer.MAX_VALUE};
        StringBuffer b = new StringBuffer();
        int sum = 0;
        for (int i = 0; i < xs.length; i++) {
            for (int j = 0; j < xs.length; j++) {
                // The calls sit above other values on the stack.
                sum = sum * 3 + Math.max(xs[i], xs[j]) - 2 * Math.min(xs[j], xs[i]);
            }
            b.append(Math.abs(xs[i])).append(',');
        }
        return b.append(sum).toString();
    }

    static String leafMathLongs(int round) {
        long[] xs = {Long.MIN_VALUE, -7L - round, -1L, 0L, 1L << 40, Long.MAX_VALUE};
        StringBuffer b = new StringBuffer();
        long sum = round;
        for (int i = 0; i < xs.length; i++) {
            for (int j = 0; j < xs.length; j++) {
                sum = sum * 5 + Math.max(xs[i], xs[j]) - Math.min(xs[j], xs[i]);
            }
            b.append(Math.abs(xs[i])).append(',');
        }
        return b.append(sum).toString();
    }

    static String leafMathFloats(int round) {
        float[] fs = {Float.NaN, -0.0f, 0.0f, -1.5f - round, Float.NEGATIVE_INFINITY, Float.MIN_VALUE};
        double[] ds = {Double.NaN, -0.0, 0.0, -2.5 - round, Double.POSITIVE_INFINITY, -Double.MIN_VALUE};
        StringBuffer b = new StringBuffer();
        for (int i = 0; i < fs.length; i++) {
            b.append(Float.floatToIntBits(Math.abs(fs[i]))).append(' ');
            b.append(Double.doubleToLongBits(Math.abs(ds[i]))).append(' ');
            for (int j = 0; j < fs.length; j++) {
                b.append(Float.floatToIntBits(Math.max(fs[i], fs[j]))).append('/');
                b.append(Float.floatToIntBits(Math.min(fs[i], fs[j]))).append('/');
                b.append(Double.doubleToLongBits(Math.max(ds[i], ds[j]))).append('/');
                b.append(Double.doubleToLongBits(Math.min(ds[i], ds[j]))).append(' ');
            }
        }
        return b.toString();
    }

    static String leafStrings(String s, int round) {
        StringBuffer b = new StringBuffer();
        b.append(s.length()).append(' ');
        for (int i = -1; i <= s.length(); i++) {
            try {
                b.append(s.charAt(i));
            } catch (StringIndexOutOfBoundsException e) {
                b.append('!');
            }
        }
        b.append(' ').append(s.indexOf("lo")).append(' ').append(s.indexOf("")).append(' ');
        b.append(s.indexOf("zz" + round));
        try {
            b.append(s.indexOf((String) null));
        } catch (NullPointerException e) {
            b.append(" npe");
        }
        return b.toString();
    }

    static String leafBuffers(int round) {
        StringBuffer sb = new StringBuffer();
        String none = null;
        sb.append("x").append(none).append('c').append(Integer.MIN_VALUE).append(round);
        // Past the first capacity, so the buffer grows and counts again.
        for (int i = 0; i < 30; i++) {
            sb.append(i).append(',');
        }
        StringBuilder sl = new StringBuilder();
        sl.append("y").append(-round).append('z');
        String out = sb.toString() + "|" + sl.toString() + "|" + sb.length() + "|" + sl.length();
        try {
            out += sb.charAt(sb.length());
        } catch (StringIndexOutOfBoundsException e) {
            out += "|past";
        }
        try {
            out += sl.charAt(-1);
        } catch (StringIndexOutOfBoundsException e) {
            out += "|before";
        }
        return out + "|" + sb.charAt(1) + sl.charAt(1);
    }

    static String leafVectors(int round) {
        Vector v = new Vector();
        StringBuffer b = new StringBuffer();
        b.append(v.isEmpty()).append(v.size());
        // Past ten, so the array grows on the body's path.
        for (int i = 0; i < 12 + round; i++) {
            v.addElement(i % 3 == 0 ? null : new Integer(i));
        }
        b.append(' ').append(v.size()).append(v.isEmpty());
        for (int i = -1; i <= v.size(); i++) {
            try {
                Object e = v.elementAt(i);
                b.append(e == null ? "n" : e.toString()).append(',');
            } catch (ArrayIndexOutOfBoundsException e) {
                b.append("oob,");
            }
        }
        // Removing takes the rest down one; an index past either end is the
        // body's, which throws.
        v.removeElementAt(1);
        v.removeElementAt(v.size() - 1);
        for (int i = -1; i <= v.size(); i += v.size() + 1) {
            try {
                v.removeElementAt(i);
            } catch (ArrayIndexOutOfBoundsException e) {
                b.append("roob,");
            }
        }
        b.append(v.size()).append(v.elementAt(1)).append(v.elementAt(v.size() - 1));
        Vector counting = new LeafCountingVector();
        counting.addElement("a");
        counting.addElement(null);
        b.append(' ').append(counting.size()).append(((LeafCountingVector) counting).adds);
        b.append(counting.elementAt(0));
        Vector strings = new LeafStringVector();
        strings.addElement("s");
        try {
            strings.addElement(new Integer(round));
            b.append(" stored");
        } catch (ArrayStoreException e) {
            b.append(" refused");
        }
        return b.append(strings.elementAt(0)).toString();
    }

    static String leafTables(int round) {
        Hashtable t = new Hashtable();
        StringBuffer b = new StringBuffer();
        Object me = new Object();
        // Past the threshold of 11 buckets, so a rehash comes on the body's
        // path.
        for (int i = 0; i < 20; i++) {
            t.put("k" + i, new Integer(i + round));
        }
        t.put(new Integer(7), "seven");
        t.put(me, "me");
        b.append(t.put("k3", "three")).append(' ');
        b.append(t.get("k3")).append(t.get("k19")).append(t.get("absent"));
        b.append(t.get(new Integer(7))).append(t.get(me)).append(t.get(new Object()));
        try {
            t.put(null, "x");
        } catch (NullPointerException e) {
            b.append(" npe1");
        }
        try {
            t.put("x", null);
        } catch (NullPointerException e) {
            b.append(" npe2");
        }
        try {
            t.get(null);
        } catch (NullPointerException e) {
            b.append(" npe3");
        }
        // A key with its own equals: from now on every lookup calls Java.
        t.put(new LeafPoint(1, 2), "p");
        b.append(' ').append(t.get(new LeafPoint(1, 2))).append(t.get("k4"));
        b.append(t.put(new LeafPoint(1, 2), "q")).append(t.size());
        b.append(' ');
        // The strings' order is the buckets', as on Java; where the
        // object's identity hash puts it is not.
        for (Enumeration e = t.keys(); e.hasMoreElements();) {
            Object k = e.nextElement();
            if (k instanceof String) {
                b.append((String) k).append(',');
            }
        }
        LeafTable g = new LeafTable();
        for (int i = 0; i < 10; i++) {
            g.put(new Integer(i), "v" + i);
        }
        b.append(' ').append(g.get(new Integer(3))).append(g.get("no")).append(g.rehashes);
        return b.toString();
    }

    static String leafIntegers(int round) {
        Integer a = new Integer(Integer.MIN_VALUE + round);
        Short s = new Short((short) (-3 - round));
        Byte y = new Byte((byte) (127 - round));
        return a.intValue() + " " + s.intValue() + " " + y.intValue() + " " + new Integer(round).intValue();
    }

    // A monitor another thread holds: the leaves must not skip it, so the
    // calls wait until it is released.
    static volatile boolean leafHeld;
    static volatile boolean leafRelease;
    static volatile boolean leafDone;

    static String leafLocked(final Object lock, final Runnable calls) throws InterruptedException {
        leafHeld = false;
        leafRelease = false;
        leafDone = false;
        Thread holder = new Thread() {
            public void run() {
                synchronized (lock) {
                    leafHeld = true;
                    while (!leafRelease) {
                        try {
                            Thread.sleep(1);
                        } catch (InterruptedException e) {
                            return;
                        }
                    }
                }
            }
        };
        holder.start();
        while (!leafHeld) {
            Thread.sleep(1);
        }
        Thread caller = new Thread() {
            public void run() {
                calls.run();
                leafDone = true;
            }
        };
        caller.start();
        Thread.sleep(50);
        boolean waited = !leafDone;
        leafRelease = true;
        holder.join();
        caller.join();
        return "waited " + waited + ", done " + leafDone;
    }

    static String leafLockedCollections(int round) throws InterruptedException {
        final Vector v = new Vector();
        v.addElement("a");
        String vector = leafLocked(v, new Runnable() {
            public void run() {
                v.addElement("b");
                v.size();
                v.elementAt(0);
            }
        });
        final Hashtable t = new Hashtable();
        t.put("a", "1");
        String table = leafLocked(t, new Runnable() {
            public void run() {
                t.put("b", "2");
                t.get("a");
            }
        });
        return vector + " " + v.size() + "; " + table + " " + t.size() + " " + round;
    }

    public static void main(String[] args) throws InterruptedException {
        for (int round = 0; round < 3; round++) {
            System.out.println(leafMathInts(round));
            System.out.println(leafMathLongs(round));
            System.out.println(leafMathFloats(round));
            System.out.println(leafStrings("hello", round));
            System.out.println(leafStrings("", round));
            System.out.println(leafBuffers(round));
            System.out.println(leafVectors(round));
            System.out.println(leafTables(round));
            System.out.println(leafIntegers(round));
            System.out.println(leafLockedCollections(round));
        }
    }
}
