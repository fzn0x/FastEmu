// Allocation, casts, throws, monitors and constants of the pool from
// compiled code. Each method is called three times, so it runs before
// and after it compiles.

public class Objects {
    static class Node {
        int value;
        Node next;

        Node(int value, Node next) {
            this.value = value;
            this.next = next;
        }
    }

    static class Oops extends Exception {
        final int code;

        Oops(int code) {
            super("oops " + code);
            this.code = code;
        }
    }

    interface Named {
        String name();
    }

    static class Cat implements Named {
        public String name() {
            return "cat";
        }
    }

    static final Object LOCK = new Object();
    static int guarded;

    static int list(int n) {
        Node head = null;
        for (int i = 0; i < n; i++) {
            head = new Node(i, head);
        }
        int sum = 0;
        for (Node p = head; p != null; p = p.next) {
            sum += p.value;
        }
        return sum;
    }

    static long arrays(int n) {
        long sum = 0;
        for (int i = 0; i < n; i++) {
            int[] a = new int[i + 1];
            Object[] o = new Object[i + 2];
            long[][] m = new long[2][i + 1];
            byte[][][] cube = new byte[2][3][i];
            a[i] = i;
            o[0] = a;
            m[1][i] = 5;
            sum += a.length + o.length + m[1].length + cube[1][2].length + m[1][i];
        }
        return sum;
    }

    static String casts(Object x) {
        StringBuffer b = new StringBuffer();
        b.append(x instanceof Named).append(' ');
        b.append(x instanceof Cat).append(' ');
        b.append(x instanceof String).append(' ');
        b.append(x instanceof int[]).append(' ');
        b.append(x instanceof Object[]).append(' ');
        try {
            Named named = (Named) x;
            b.append(named == null ? "null" : named.name());
        } catch (ClassCastException e) {
            b.append("cce");
        }
        try {
            String s = (String) x;
            b.append(' ').append(s);
        } catch (ClassCastException e) {
            b.append(" cce");
        }
        return b.toString();
    }

    static int thrower(int k) throws Oops {
        if (k % 2 == 1) {
            throw new Oops(k);
        }
        return k;
    }

    static String throwing(int k) {
        StringBuffer b = new StringBuffer();
        try {
            b.append(thrower(k));
        } catch (Oops e) {
            b.append(e.getMessage()).append(' ').append(e.code);
        } finally {
            b.append(" finally");
        }
        try {
            try {
                throw new RuntimeException("inner " + k);
            } catch (RuntimeException e) {
                throw new IllegalArgumentException(e.getMessage());
            }
        } catch (IllegalArgumentException e) {
            b.append(' ').append(e.getMessage());
        }
        Throwable t = null;
        try {
            throw t;
        } catch (NullPointerException e) {
            b.append(" npe");
        } catch (Throwable other) {
            b.append(" other");
        }
        return b.toString();
    }

    static synchronized int locked(int k) {
        synchronized (LOCK) {
            guarded += k;
            synchronized (LOCK) {
                guarded *= 2;
            }
        }
        return guarded;
    }

    static int lockThrow(int k) {
        try {
            synchronized (LOCK) {
                if (k > 1) {
                    throw new IllegalStateException();
                }
                guarded++;
            }
        } catch (IllegalStateException e) {
            guarded--;
        }
        Object none = k > 100 ? LOCK : null;
        try {
            synchronized (none) {
                guarded = 0;
            }
        } catch (NullPointerException e) {
            guarded += 10;
        }
        return guarded;
    }

    static String constants(int k) {
        String a = "same";
        String b = "same";
        Class c = Objects.class;
        Class d = Node.class;
        return (a == b) + " " + c.getName() + " " + d.getName() + " " + "k=" + k;
    }

    static int many(int n) {
        int alive = 0;
        for (int i = 0; i < n; i++) {
            Node node = new Node(i, null);
            int[] tmp = new int[16];
            tmp[i & 15] = node.value;
            alive += tmp[i & 15] & 1;
        }
        return alive;
    }

    public static void main(String[] args) {
        Object[] things = {new Cat(), "text", new int[2], new Object[1], null, new Object()};
        for (int round = 0; round < 3; round++) {
            System.out.println(list(100 + round));
            System.out.println(arrays(20 + round));
            for (int i = 0; i < things.length; i++) {
                System.out.println(casts(things[i]));
            }
            for (int k = 0; k < 3; k++) {
                System.out.println(throwing(k));
            }
            System.out.println(locked(round + 1) + " " + lockThrow(round));
            System.out.println(constants(round));
            System.out.println(many(200000 + round));
        }
    }
}
