// Fields, statics and array elements of every type, read and written by
// methods that run interpreted, compiled once hot, and compiled at once:
// each method is called three times, so it runs before and after it
// compiles. The checks that fail, a null object, an index out of bounds
// and a store of the wrong class, throw as the interpreter throws them.

public class Fields {
    boolean z;
    byte b;
    char c;
    short s;
    int i;
    long j;
    float f;
    double d;
    Object o;
    int[] a;

    static boolean sz;
    static byte sb;
    static char sc;
    static short ss;
    static int si;
    static long sj;
    static float sf;
    static double sd;
    static Object so;

    static int fill(Fields x, int n) {
        x.z = (n & 1) == 1;
        x.b = (byte) (n * 37);
        x.c = (char) (n * 1000 + 7);
        x.s = (short) (n * -301);
        x.i = n * 123456789;
        x.j = (long) n * 9876543210L;
        x.f = n / 3.0f;
        x.d = n / 7.0;
        x.o = x;
        x.a = new int[n + 1];
        return x.i;
    }

    static String show(Fields x) {
        return x.z + " " + x.b + " " + (int) x.c + " " + x.s + " " + x.i + " " + x.j + " "
                + x.f + " " + x.d + " " + (x.o == x) + " " + x.a.length;
    }

    static long statics(int n) {
        sz = !sz;
        sb += (byte) n;
        sc += (char) (n * 3);
        ss -= (short) n;
        si += n * 7;
        sj += (long) n << 33;
        sf += 0.5f * n;
        sd -= 0.25 * n;
        so = sz ? (Object) "on" : null;
        return si + sj + sb + sc + ss + (long) sf + (long) sd + (so == null ? 1 : 2);
    }

    static long ints(int n) {
        int[] a = new int[n];
        for (int k = 0; k < n; k++) {
            a[k] = k * k - 3 * k;
        }
        long sum = 0;
        for (int k = 0; k < a.length; k++) {
            sum += a[k];
        }
        return sum;
    }

    static long others(int n) {
        long[] l = new long[n];
        float[] f = new float[n];
        double[] d = new double[n];
        byte[] b = new byte[n];
        char[] c = new char[n];
        short[] s = new short[n];
        boolean[] z = new boolean[n];
        Object[] o = new Object[n];
        for (int k = 0; k < n; k++) {
            l[k] = (long) k << 40 | k;
            f[k] = k * 1.5f;
            d[k] = k / 3.0;
            b[k] = (byte) (k * 50);
            c[k] = (char) (65535 - k * 17);
            s[k] = (short) (k * 999);
            z[k] = k % 3 == 0;
            o[k] = (k & 1) == 0 ? (Object) l : null;
        }
        long sum = 0;
        for (int k = 0; k < n; k++) {
            sum += l[k] + (long) f[k] + (long) (d[k] * 100) + b[k] + c[k] + s[k]
                    + (z[k] ? 1 : 0) + (o[k] == l ? 3 : 4);
        }
        return sum;
    }

    static int sieve(int n) {
        boolean[] composite = new boolean[n + 1];
        int count = 0;
        for (int p = 2; p <= n; p++) {
            if (!composite[p]) {
                count++;
                for (int q = p * 2; q <= n; q += p) {
                    composite[q] = true;
                }
            }
        }
        return count;
    }

    static int[][] grid(int w, int h) {
        int[][] g = new int[h][w];
        for (int y = 0; y < h; y++) {
            for (int x = 0; x < w; x++) {
                g[y][x] = x * y;
            }
        }
        return g;
    }

    static String faults(int k) {
        StringBuffer out = new StringBuffer();
        int[] a = new int[3];
        try {
            a[k] = 1;
            out.append("stored ");
        } catch (ArrayIndexOutOfBoundsException e) {
            out.append(e.getMessage()).append(' ');
        }
        int[] none = k > 100 ? a : null;
        try {
            out.append(none[0]);
        } catch (NullPointerException e) {
            out.append("npe ");
        }
        Fields x = k > 100 ? new Fields() : null;
        try {
            out.append(x.i);
        } catch (NullPointerException e) {
            out.append("npe ");
        }
        Object[] strings = new String[2];
        try {
            strings[0] = "fine";
            strings[1] = new Integer(k);
            out.append("stored");
        } catch (ArrayStoreException e) {
            out.append("ase ").append(e.getMessage());
        }
        try {
            out.append(none.length);
        } catch (NullPointerException e) {
            out.append(" npe");
        }
        return out.toString();
    }

    static Object[] keep;

    // An array read, then dropped, a collection, and a shorter array in
    // the freed one's slot: the index past its end throws. The objects
    // kept fill every free slot first, so the dropped array is the last
    // slot of FastEmu's heap, and the next one takes its place.
    static String reuse(int k) {
        keep = null;
        System.gc();
        keep = new Object[20000];
        for (int n = 0; n < keep.length; n++) {
            keep[n] = new Object();
        }
        int[] a = new int[10 + k];
        a[7] = 7;
        int seen = a[7];
        a = null;
        System.gc();
        a = new int[5];
        try {
            seen += a[7];
            return "read " + seen;
        } catch (ArrayIndexOutOfBoundsException e) {
            return "aioobe " + seen;
        }
    }

    public static void main(String[] args) {
        for (int round = 0; round < 3; round++) {
            Fields x = new Fields();
            System.out.println(fill(x, round + 2) + " " + show(x));
            System.out.println(statics(round + 1));
            System.out.println(ints(1000 + round));
            System.out.println(others(50 + round));
            System.out.println(sieve(10000 + round));
            int[][] g = grid(5 + round, 4);
            System.out.println(g.length + " " + g[3].length + " " + g[3][4]);
            for (int k = -1; k <= 3; k++) {
                System.out.println(faults(k));
            }
            System.out.println(reuse(round));
        }
    }
}
