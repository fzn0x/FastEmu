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

    abstract static class Shape {
        final int sides;

        Shape(int sides) {
            this.sides = sides;
        }

        abstract int area();
    }

    static class Square extends Shape {
        final int size;

        Square(int size) {
            super(4);
            this.size = size;
        }

        int area() {
            return size * size;
        }
    }

    // Initialized at its first `new`, which says so.
    static class Late {
        static int made;

        static {
            System.out.println("Late initialized");
        }

        Late() {
            made++;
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

    // An array of every type, of a class and of arrays, a subclass of an
    // abstract class, and a class initialized at its first `new`.
    static String kinds(int n) {
        boolean[] z = new boolean[n];
        byte[] y = new byte[n];
        char[] c = new char[n];
        short[] s = new short[n];
        int[] i = new int[n];
        long[] l = new long[n];
        float[] f = new float[n];
        double[] d = new double[n];
        String[] t = new String[n];
        Node[][] m = new Node[n][];
        z[n - 1] = true;
        y[n - 1] = (byte) -n;
        c[n - 1] = (char) ('a' + n);
        s[n - 1] = (short) (1000 * n);
        i[n - 1] = n * n;
        l[n - 1] = (long) n << 40;
        f[n - 1] = n / 4.0f;
        d[n - 1] = n / 8.0;
        t[n - 1] = "t" + n;
        m[n - 1] = new Node[] {new Node(n, null)};
        int lengths = z.length + y.length + c.length + s.length + i.length + l.length
                + f.length + d.length + t.length + m.length;
        Shape shape = new Square(n);
        new Late();
        return lengths + " " + z[n - 1] + " " + y[n - 1] + " " + c[n - 1] + " " + s[n - 1]
                + " " + i[n - 1] + " " + l[n - 1] + " " + f[n - 1] + " " + d[n - 1]
                + " " + t[n - 1] + " " + m[n - 1][0].value + " " + z[0] + " " + t[0]
                + " " + m[0] + " " + shape.area() + " " + shape.sides + " " + Late.made;
    }

    // An array of `n` elements of every kind, each made or refused. The
    // third call is compiled after the first two resolved every class.
    static String sizes(int n) {
        StringBuffer b = new StringBuffer();
        for (int k = 0; k < 11; k++) {
            try {
                Object a;
                switch (k) {
                    case 0: a = new boolean[n]; break;
                    case 1: a = new byte[n]; break;
                    case 2: a = new char[n]; break;
                    case 3: a = new short[n]; break;
                    case 4: a = new int[n]; break;
                    case 5: a = new long[n]; break;
                    case 6: a = new float[n]; break;
                    case 7: a = new double[n]; break;
                    case 8: a = new String[n]; break;
                    case 9: a = new Node[n][]; break;
                    default: a = new int[2][n]; break;
                }
                b.append("made,");
            } catch (NegativeArraySizeException e) {
                b.append("negative,");
            }
        }
        return b.toString();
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
            System.out.println(kinds(3 + round));
            System.out.println(sizes(1 - round));
        }
    }
}
