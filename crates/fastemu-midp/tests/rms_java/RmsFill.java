import javax.microedition.rms.RecordStore;

/**
 * Fills one store a record at a time: args[0] records of args[1] bytes,
 * each added on its own, so each add saves the whole store again.
 */
public class RmsFill extends RmsTest {
    public static void main(String[] args) throws Exception {
        int count = Integer.parseInt(args[0]);
        int size = Integer.parseInt(args[1]);
        RecordStore rs = RecordStore.openRecordStore("fill", true);
        byte[] record = new byte[size];
        for (int i = 0; i < count; i++) {
            record[0] = (byte) i;
            rs.addRecord(record, 0, size);
        }
        say("records " + rs.getNumRecords());
        rs.closeRecordStore();
    }
}
